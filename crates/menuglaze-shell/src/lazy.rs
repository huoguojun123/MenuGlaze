//! v0.2 懒加载会话与菜单代理：
//! - QueryContextMenu：插入带图标/干净分隔线的分组项（不占命令 ID），为后续懒加载与补回项预留命令 ID 区间。
//! - WM_INITMENUPOPUP：鼠标悬停首次展开某分组子菜单时，才 CoCreateInstance + Initialize + QueryContextMenu 对应第三方扩展。
//! - InvokeCommand / GetCommandString / HandleMenuMsg(2)：把命令与自绘消息路由回对应的第三方 IContextMenu。
//! - Shift / action="block"：首屏同步加载被 Blocked 跳过的项并直接插入顶层，功能与逃生舱完整保留。

use crate::{hook, icons, registry};
use menuglaze_core::config::{Config, Position};
use menuglaze_core::context::SceneContext;
use menuglaze_core::lazy_plan::{desired_blocked_clsids, plan_lazy};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use windows::core::{IUnknown, Interface, GUID, PCSTR, PWSTR};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, IDataObject, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IContextMenu3, ILClone, ILFree, IShellExtInit, CMF_EXTENDEDVERBS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, InsertMenuItemW, RemoveMenu,
    HMENU, MENUITEMINFOW, MFS_DEFAULT, MFT_SEPARATOR, MF_BYPOSITION, MIIM_BITMAP, MIIM_DATA,
    MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
};

/// 默认每个 handler 预留的命令 ID 跨度（在可用区间紧张时自动收缩）。
pub const DEFAULT_PER_SPAN: u32 = 512;
const MIN_PER_SPAN: u32 = 128;
/// 标识 MenuGlaze 插入的分组根菜单项，用于重复调用时幂等清理，避免重复分组。
pub const MG_GROUP_MAGIC: usize = 0x4D47_5A21; // "MGZ!"
/// `CMIC_MASK_UNICODE`（部分 windows crate 版本未导出常量名）。
const CMIC_MASK_UNICODE_FLAG: u32 = 0x0000_0010;
const E_INVALIDARG: windows::core::HRESULT = windows::core::HRESULT(0x8007_0057u32 as i32);
const E_NOTIMPL: windows::core::HRESULT = windows::core::HRESULT(0x8000_4001u32 as i32);

pub struct PidlGuard(pub *mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(Some(self.0 as *const ITEMIDLIST)) };
            self.0 = std::ptr::null_mut();
        }
    }
}

pub struct LiveHandler {
    pub icm: IContextMenu,
}

pub struct LazySlot {
    pub clsid: String,
    pub slot: usize,
}

pub struct GroupRuntime {
    pub handlers: Vec<LazySlot>,
    pub loaded: bool,
}

pub struct LazySession {
    pub pidl_folder: PidlGuard,
    pub pdtobj: Option<IDataObject>,
    pub hkey_progid: HKEY, // 借用 Explorer 的 HKEY，不关闭
    pub uflags: u32,
    pub idcmdfirst: u32,
    pub per_span: u32,
    pub next_slot: usize,
    pub live_handlers: Vec<Option<LiveHandler>>,
    pub groups: HashMap<usize, GroupRuntime>,
    pub reserved: u32,
}

impl Drop for LazySession {
    fn drop(&mut self) {
        // 先释放第三方 COM 对象（在 pidl_folder / pdtobj 仍存活时释放最安全）；
        // 不销毁子菜单 HMENU，子菜单随根菜单由调用方统一销毁。
        self.live_handlers.clear();
        self.groups.clear();
    }
}

impl LazySession {
    fn alloc_slot(&mut self) -> usize {
        let s = self.next_slot;
        self.next_slot += 1;
        if self.live_handlers.len() <= s {
            self.live_handlers.resize_with(s + 1, || None);
        }
        s
    }
}

thread_local! {
    static SESSION: RefCell<Option<LazySession>> = const { RefCell::new(None) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// 上次 QueryContextMenu 在同一根菜单上同步插入的顶层项 wID 列表，防止同一菜单被多个作用域实例重复补回。
    static LAST_TOP_INSERTS: RefCell<(usize, Vec<u32>)> = const { RefCell::new((0, Vec::new())) };
}

pub fn clear_session() {
    hook::uninstall_current_thread_hook();
    let old = SESSION.with(|s| s.borrow_mut().take());
    drop(old);
}

/// 纯计算：根据点击命令相对偏移找到 (slot, 子扩展内部局部命令偏移)。
pub fn route_command_offset(offset: u32, per_span: u32, live_len: usize) -> Option<(usize, u32)> {
    if per_span == 0 {
        return None;
    }
    let slot = (offset / per_span) as usize;
    if slot >= live_len {
        return None;
    }
    Some((slot, offset % per_span))
}

unsafe fn menu_item_count(hmenu: HMENU) -> u32 {
    GetMenuItemCount(Some(hmenu)).max(0) as u32
}

unsafe fn item_info(
    hmenu: HMENU,
    pos: u32,
    mask: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_MASK,
) -> Option<MENUITEMINFOW> {
    let mut mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        ..Default::default()
    };
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_ok() {
        Some(mii)
    } else {
        None
    }
}

pub fn is_separator_at(hmenu: HMENU, pos: u32) -> bool {
    unsafe {
        item_info(hmenu, pos, MIIM_FTYPE)
            .map(|m| (m.fType.0 & MFT_SEPARATOR.0) != 0)
            .unwrap_or(false)
    }
}

/// 计算各 Position 的插入起点（索引位置）。
pub fn compute_insertion_index(hmenu: HMENU, pos: Position) -> u32 {
    unsafe {
        let count = menu_item_count(hmenu);
        match pos {
            Position::Top => 0,
            Position::Bottom => count,
            Position::AfterOpen => {
                if count == 0 {
                    return 0;
                }
                let mut anchor = 0u32;
                for i in 0..count {
                    if let Some(mii) = item_info(hmenu, i, MIIM_STATE) {
                        if (mii.fState.0 & MFS_DEFAULT.0) != 0 {
                            anchor = i;
                            break;
                        }
                    }
                }
                let mut p = anchor + 1;
                while p < count && is_separator_at(hmenu, p) {
                    p += 1;
                }
                p
            }
        }
    }
}

fn insert_separator(hmenu: HMENU, pos: u32) {
    let mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        fType: MFT_SEPARATOR,
        ..Default::default()
    };
    unsafe {
        let _ = InsertMenuItemW(hmenu, pos, true, &mii);
    }
}

fn insert_submenu_item(
    hmenu: HMENU,
    pos: u32,
    title: &str,
    icon: Option<windows::Win32::Graphics::Gdi::HBITMAP>,
    sub: HMENU,
) {
    let mut title_w: Vec<u16> = title.encode_utf16().collect();
    title_w.push(0);
    let mut mask = MIIM_ID | MIIM_STRING | MIIM_SUBMENU | MIIM_DATA;
    if icon.is_some() {
        mask |= MIIM_BITMAP;
    }
    let mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        wID: 0, // 带 hSubMenu 的项不占命令 ID
        hSubMenu: sub,
        dwTypeData: PWSTR(title_w.as_mut_ptr()),
        dwItemData: MG_GROUP_MAGIC,
        hbmpItem: icon.unwrap_or_default(),
        ..Default::default()
    };
    unsafe {
        let _ = InsertMenuItemW(hmenu, pos, true, &mii);
    }
}

/// 清理重复/孤立分隔线：去掉首、尾分隔线并折叠连续分隔线。
pub fn tidy_submenu_separators(hmenu: HMENU) {
    unsafe {
        loop {
            let n = menu_item_count(hmenu);
            if n > 0 && is_separator_at(hmenu, n - 1) {
                let _ = RemoveMenu(hmenu, n - 1, MF_BYPOSITION);
            } else {
                break;
            }
        }
        while menu_item_count(hmenu) > 0 && is_separator_at(hmenu, 0) {
            let _ = RemoveMenu(hmenu, 0, MF_BYPOSITION);
        }
        let mut i = 1u32;
        while i < menu_item_count(hmenu) {
            if is_separator_at(hmenu, i) && is_separator_at(hmenu, i - 1) {
                let _ = RemoveMenu(hmenu, i, MF_BYPOSITION);
            } else {
                i += 1;
            }
        }
    }
}

/// 若调用方传入的 HMENU 上已存在 MenuGlaze 上次插入的分组项，先干净移除（连同其子菜单）。
pub fn remove_existing_mg_groups(hmenu: HMENU) {
    unsafe {
        let n = menu_item_count(hmenu);
        for i in (0..n).rev() {
            if let Some(mii) = item_info(hmenu, i, MIIM_DATA | MIIM_SUBMENU) {
                if mii.dwItemData == MG_GROUP_MAGIC {
                    let sub = mii.hSubMenu;
                    let _ = RemoveMenu(hmenu, i, MF_BYPOSITION);
                    if !sub.0.is_null() {
                        let _ = DestroyMenu(sub);
                    }
                }
            }
        }
    }
}

fn create_initialized_icm(
    clsid_str: &str,
    pidl: *const ITEMIDLIST,
    pdtobj: &Option<IDataObject>,
    hkey_progid: HKEY,
) -> Option<IContextMenu> {
    let guid: GUID = registry::parse_clsid(clsid_str)?;
    unsafe {
        let icm: IContextMenu =
            CoCreateInstance(&guid, None::<&IUnknown>, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(init) = icm.cast::<IShellExtInit>() {
            let pidl_opt = if pidl.is_null() { None } else { Some(pidl) };
            let hk_opt = if hkey_progid.0.is_null() {
                None
            } else {
                Some(hkey_progid)
            };
            let _ = init.Initialize(pidl_opt, pdtobj.as_ref(), hk_opt);
        }
        Some(icm)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn query_context_menu(
    hmenu: HMENU,
    indexmenu: u32,
    idcmdfirst: u32,
    idcmdlast: u32,
    uflags: u32,
    cfg: Arc<Config>,
    scene: SceneContext,
    pidl_folder_raw: *const ITEMIDLIST,
    pdtobj: Option<IDataObject>,
    hkey_progid: HKEY,
) -> windows::core::HRESULT {
    // 1. 清理本线程上一次未结束会话（防重入兜底）
    clear_session();

    if !cfg.general.enabled || !cfg.lazy.enabled {
        return windows::core::HRESULT(0);
    }

    remove_existing_mg_groups(hmenu);
    remove_previous_top_inserts(hmenu);

    let shift_down = (unsafe { GetKeyState(VK_SHIFT.0 as i32) } as u16 & 0x8000) != 0
        || (uflags & CMF_EXTENDEDVERBS) != 0;

    let candidates = registry::enumerate_context_handlers();
    let is_shift = shift_down && cfg.general.bypass_on_shift;

    // 计算本次要预留 ID 的 handler 总数，自适应 per_span 保证落在 [idcmdfirst, idcmdlast] 内
    let available = if idcmdlast > idcmdfirst {
        idcmdlast - idcmdfirst
    } else {
        32767
    };
    let plan = if is_shift {
        None
    } else {
        Some(plan_lazy(&candidates, &cfg, &scene))
    };
    let total_handlers = if is_shift {
        desired_blocked_clsids(&candidates, &cfg).len()
    } else if let Some(p) = &plan {
        p.top_level_fallback.len() + p.group_handlers.iter().map(|v| v.len()).sum::<usize>()
    } else {
        0
    };
    let per_span = if total_handlers == 0 {
        DEFAULT_PER_SPAN
    } else {
        (available / total_handlers as u32).clamp(MIN_PER_SPAN, DEFAULT_PER_SPAN)
    };

    let pidl_clone = if pidl_folder_raw.is_null() {
        PidlGuard(std::ptr::null_mut())
    } else {
        unsafe { PidlGuard(ILClone(pidl_folder_raw)) }
    };

    let mut session = LazySession {
        pidl_folder: pidl_clone,
        pdtobj,
        hkey_progid,
        uflags,
        idcmdfirst,
        per_span,
        next_slot: 0,
        live_handlers: Vec::new(),
        groups: HashMap::new(),
        reserved: 0,
    };

    if is_shift {
        // Shift 全量逃生舱：同步加载被 Blocked 跳过的扩展，直接插到顶层
        let start_pos_shift = indexmenu.min(unsafe { menu_item_count(hmenu) });
        let clsids = desired_blocked_clsids(&candidates, &cfg);
        let mut pos = indexmenu;
        for clsid in clsids {
            let slot = session.alloc_slot();
            let cmd_first = idcmdfirst.saturating_add((slot as u32).saturating_mul(per_span));
            let cmd_last = cmd_first.saturating_add(per_span - 1);
            if let Some(icm) = create_initialized_icm(
                &clsid,
                session.pidl_folder.0 as *const ITEMIDLIST,
                &session.pdtobj,
                session.hkey_progid,
            ) {
                unsafe {
                    let cur = menu_item_count(hmenu);
                    let insert_at = pos.min(cur);
                    let before = menu_item_count(hmenu);
                    let hr = icm.QueryContextMenu(hmenu, insert_at, cmd_first, cmd_last, uflags);
                    let after = menu_item_count(hmenu);
                    if hr.0 >= 0 {
                        session.live_handlers[slot] = Some(LiveHandler { icm });
                    }
                    pos = insert_at + (after.saturating_sub(before));
                }
            }
        }
        session.reserved = (session.next_slot as u32).saturating_mul(per_span);
        let reserved = session.reserved;
        record_top_inserts(hmenu, start_pos_shift, pos);
        SESSION.with(|s| *s.borrow_mut() = Some(session));
        return windows::core::HRESULT(reserved as i32);
    }

    let Some(plan) = plan else {
        return windows::core::HRESULT(0);
    };

    // ---- 非 Shift 模式 ----
    // 2. 同步补回 top_level_fallback（因场景不匹配未进分组、但已被 Blocked 的扩展，绝不丢失）
    let mut fallback_span: Option<(u32, u32)> = None;
    if !plan.top_level_fallback.is_empty() {
        let fb_start = indexmenu.min(unsafe { menu_item_count(hmenu) });
        let mut pos = indexmenu;
        for cand in &plan.top_level_fallback {
            let slot = session.alloc_slot();
            let cmd_first = idcmdfirst.saturating_add((slot as u32).saturating_mul(per_span));
            let cmd_last = cmd_first.saturating_add(per_span - 1);
            if let Some(icm) = create_initialized_icm(
                &cand.clsid,
                session.pidl_folder.0 as *const ITEMIDLIST,
                &session.pdtobj,
                session.hkey_progid,
            ) {
                unsafe {
                    let cur = menu_item_count(hmenu);
                    let insert_at = pos.min(cur);
                    let before = menu_item_count(hmenu);
                    let hr = icm.QueryContextMenu(hmenu, insert_at, cmd_first, cmd_last, uflags);
                    let after = menu_item_count(hmenu);
                    if hr.0 >= 0 {
                        session.live_handlers[slot] = Some(LiveHandler { icm });
                    }
                    pos = insert_at + (after.saturating_sub(before));
                }
            }
        }
        if pos > fb_start {
            fallback_span = Some((fb_start, pos));
        }
    }
    if let Some((s0, s1)) = fallback_span {
        record_top_inserts(hmenu, s0, s1);
    }

    // 3. 为存活分组创建 HMENU 与 LazySlot，按 Position 分块插入带图标分组项
    let gcount = plan.groups.len();
    let mut group_hmenus: Vec<HMENU> = vec![HMENU::default(); gcount];
    for gi in 0..gcount {
        let Ok(hm) = (unsafe { CreatePopupMenu() }) else {
            continue;
        };
        group_hmenus[gi] = hm;
        let slots: Vec<LazySlot> = plan.group_handlers[gi]
            .iter()
            .map(|c| LazySlot {
                clsid: c.clsid.clone(),
                slot: session.alloc_slot(),
            })
            .collect();
        session.groups.insert(
            hm.0 as usize,
            GroupRuntime {
                handlers: slots,
                loaded: false,
            },
        );
    }

    // 先挂嵌套子分组到父分组菜单内
    for gi in 0..gcount {
        if group_hmenus[gi].0.is_null() {
            continue;
        }
        if let Some(p) = plan.groups[gi].parent {
            let phm = group_hmenus[p];
            if !phm.0.is_null() {
                let pos = unsafe { menu_item_count(phm) };
                let icon = icons::menu_icon_for(plan.groups[gi].icon.as_deref());
                insert_submenu_item(phm, pos, &plan.groups[gi].title, icon, group_hmenus[gi]);
            }
        }
    }

    // 顶层分组按 Top -> AfterOpen -> Bottom 顺序成块插入，每块上下各一条干净分隔线
    for position in [Position::Top, Position::AfterOpen, Position::Bottom] {
        let indices: Vec<usize> = (0..gcount)
            .filter(|&gi| {
                plan.groups[gi].parent.is_none()
                    && plan.groups[gi].position == position
                    && !group_hmenus[gi].0.is_null()
            })
            .collect();
        if indices.is_empty() {
            continue;
        }
        let base = compute_insertion_index(hmenu, position);
        for (k, gi) in indices.iter().enumerate() {
            let icon = icons::menu_icon_for(plan.groups[*gi].icon.as_deref());
            insert_submenu_item(
                hmenu,
                base + k as u32,
                &plan.groups[*gi].title,
                icon,
                group_hmenus[*gi],
            );
        }
        let n = indices.len() as u32;
        let total = unsafe { menu_item_count(hmenu) };
        if base + n < total && !is_separator_at(hmenu, base + n) {
            insert_separator(hmenu, base + n);
        }
        if base > 0 && !is_separator_at(hmenu, base - 1) {
            insert_separator(hmenu, base);
        }
    }
    // 视觉美化：折叠首屏相邻的重复分隔线（只合并连续 MFT_SEPARATOR，绝不动真实条目与首尾边界）
    collapse_adjacent_separators(hmenu);

    session.reserved = (session.next_slot as u32).saturating_mul(per_span);
    let reserved = session.reserved;
    let has_groups = !session.groups.is_empty();
    SESSION.with(|s| *s.borrow_mut() = Some(session));

    if has_groups {
        hook::install_session_hook(hmenu);
    }

    windows::core::HRESULT(reserved as i32)
}

fn collapse_adjacent_separators(hmenu: HMENU) {
    unsafe {
        let mut i = 1u32;
        while i < menu_item_count(hmenu) {
            if is_separator_at(hmenu, i) && is_separator_at(hmenu, i - 1) {
                let _ = RemoveMenu(hmenu, i, MF_BYPOSITION);
            } else {
                i += 1;
            }
        }
    }
}

fn remove_previous_top_inserts(hmenu: HMENU) {
    let (prev_hm, wids) = LAST_TOP_INSERTS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if prev_hm != hmenu.0 as usize || wids.is_empty() {
        return;
    }
    unsafe {
        let n = menu_item_count(hmenu);
        for i in (0..n).rev() {
            if is_separator_at(hmenu, i) {
                continue;
            }
            if let Some(mii) = item_info(hmenu, i, MIIM_ID | MIIM_SUBMENU) {
                if mii.hSubMenu.0.is_null() && mii.wID != 0 && wids.contains(&mii.wID) {
                    let _ = RemoveMenu(hmenu, i, MF_BYPOSITION);
                }
            }
        }
    }
}

fn record_top_inserts(hmenu: HMENU, pos_start: u32, pos_end: u32) {
    let mut wids = Vec::new();
    unsafe {
        let n = menu_item_count(hmenu);
        for i in pos_start..pos_end.min(n) {
            if let Some(mii) = item_info(hmenu, i, MIIM_ID) {
                if mii.wID != 0 {
                    wids.push(mii.wID);
                }
            }
        }
    }
    LAST_TOP_INSERTS.with(|c| *c.borrow_mut() = (hmenu.0 as usize, wids));
}

/// 由 WH_CALLWNDPROC 钩子调用：当某懒加载分组子菜单首次收到 WM_INITMENUPOPUP 时即时加载其 handler。
pub fn on_init_menu_popup(hmenu: HMENU) {
    let already = BUSY.with(|b| b.get());
    if already {
        return;
    }

    // 从 TLS 摘出本次填充所需的上下文（立即置 loaded 防重入，外部 COM 调用前释放 borrow）
    let extracted = SESSION.with(|s| {
        let mut borrow = s.borrow_mut();
        let sess = borrow.as_mut()?;
        let group = sess.groups.get_mut(&(hmenu.0 as usize))?;
        if group.loaded {
            return None;
        }
        group.loaded = true;
        Some((
            group
                .handlers
                .iter()
                .map(|h| (h.clsid.clone(), h.slot))
                .collect::<Vec<_>>(),
            sess.pidl_folder.0 as *const ITEMIDLIST,
            sess.pdtobj.clone(),
            sess.hkey_progid,
            sess.idcmdfirst,
            sess.per_span,
            sess.uflags,
        ))
    });

    let Some((handlers, pidl, pdtobj, hkey, idcmdfirst, per_span, uflags)) = extracted else {
        return;
    };

    // 使用独立 ILClone 副本防止填充期间会话被替换导致 PIDL 悬空
    let local_pidl = if pidl.is_null() {
        PidlGuard(std::ptr::null_mut())
    } else {
        unsafe { PidlGuard(ILClone(pidl)) }
    };

    BUSY.with(|b| b.set(true));
    let mut loaded_icms: Vec<(usize, IContextMenu)> = Vec::new();

    for (clsid, slot) in &handlers {
        if let Some(icm) =
            create_initialized_icm(clsid, local_pidl.0 as *const ITEMIDLIST, &pdtobj, hkey)
        {
            unsafe {
                let cmd_first = idcmdfirst.saturating_add((*slot as u32).saturating_mul(per_span));
                let cmd_last = cmd_first.saturating_add(per_span - 1);
                let pos = menu_item_count(hmenu);
                let _ = icm.QueryContextMenu(hmenu, pos, cmd_first, cmd_last, uflags);
            }
            loaded_icms.push((*slot, icm));
        }
    }

    BUSY.with(|b| b.set(false));

    // 外部 COM 调用结束后才写回 session（若菜单在此期间关闭、session 已清空则安全丢弃引用）
    SESSION.with(|s| {
        if let Some(sess) = s.borrow_mut().as_mut() {
            for (slot, icm) in loaded_icms {
                if slot < sess.live_handlers.len() {
                    sess.live_handlers[slot] = Some(LiveHandler { icm });
                }
            }
        }
    });

    tidy_submenu_separators(hmenu);
}

pub fn invoke_command(
    pici: *const windows::Win32::UI::Shell::CMINVOKECOMMANDINFO,
) -> windows::core::Result<()> {
    if pici.is_null() {
        return Err(windows::core::Error::from_hresult(E_INVALIDARG));
    }
    let pici_ref = unsafe { &*pici };
    let raw_verb = pici_ref.lpVerb.0 as usize;
    // 仅接受数字命令（高字为 0）；字符串 verb 不由懒加载代理转发
    if (raw_verb >> 16) != 0 {
        return Err(windows::core::Error::from_hresult(E_INVALIDARG));
    }
    let offset = raw_verb as u32;

    let target: Option<(IContextMenu, u32)> = SESSION.with(|s| {
        let borrow = s.borrow();
        let sess = borrow.as_ref()?;
        let (slot, local) = route_command_offset(offset, sess.per_span, sess.live_handlers.len())?;
        let h = sess.live_handlers.get(slot)?.as_ref()?;
        Some((h.icm.clone(), local))
    });

    let Some((icm, local)) = target else {
        return Err(windows::core::Error::from_hresult(E_INVALIDARG));
    };

    let mut fwd = *pici_ref;
    fwd.fMask &= !CMIC_MASK_UNICODE_FLAG;
    fwd.lpVerb = PCSTR(local as usize as *const u8);
    unsafe { icm.InvokeCommand(&fwd) }
}

pub fn get_command_string(
    idcmd: usize,
    utype: u32,
    preserved: *const u32,
    pszname: windows::core::PSTR,
    cchmax: u32,
) -> windows::core::Result<()> {
    let target: Option<(IContextMenu, usize)> = SESSION.with(|s| {
        let borrow = s.borrow();
        let sess = borrow.as_ref()?;
        let (slot, local) =
            route_command_offset(idcmd as u32, sess.per_span, sess.live_handlers.len())?;
        let h = sess.live_handlers.get(slot)?.as_ref()?;
        Some((h.icm.clone(), local as usize))
    });
    let Some((icm, local)) = target else {
        return Err(windows::core::Error::from_hresult(E_INVALIDARG));
    };
    let pres = if preserved.is_null() {
        None
    } else {
        Some(preserved)
    };
    unsafe { icm.GetCommandString(local, utype, pres, pszname, cchmax) }
}

fn snapshot_live_icms() -> Vec<IContextMenu> {
    SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .map(|sess| {
                sess.live_handlers
                    .iter()
                    .filter_map(|h| h.as_ref().map(|x| x.icm.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

pub fn handle_menu_msg(umsg: u32, wparam: WPARAM, lparam: LPARAM) -> windows::core::Result<()> {
    for icm in snapshot_live_icms() {
        if let Ok(icm2) = icm.cast::<IContextMenu2>() {
            unsafe {
                let _ = icm2.HandleMenuMsg(umsg, wparam, lparam);
            }
        }
    }
    Ok(())
}

pub fn handle_menu_msg2(
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    plresult: *mut LRESULT,
) -> windows::core::Result<()> {
    let mut any_ok = false;
    let pres = if plresult.is_null() {
        None
    } else {
        Some(plresult)
    };
    for icm in snapshot_live_icms() {
        if let Ok(icm3) = icm.cast::<IContextMenu3>() {
            unsafe {
                if icm3.HandleMenuMsg2(umsg, wparam, lparam, pres).is_ok() {
                    any_ok = true;
                }
            }
        }
    }
    if any_ok {
        Ok(())
    } else {
        // 返回 E_NOTIMPL 让 Explorer 回退调用 IContextMenu2::HandleMenuMsg
        Err(windows::core::Error::from_hresult(E_NOTIMPL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, SetMenuDefaultItem, MF_STRING};

    fn append_text(hmenu: HMENU, text: &str, id: usize) {
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            AppendMenuW(hmenu, MF_STRING, id, PCWSTR(w.as_ptr())).unwrap();
        }
    }

    fn append_sep(hmenu: HMENU) {
        unsafe {
            AppendMenuW(
                hmenu,
                windows::Win32::UI::WindowsAndMessaging::MF_SEPARATOR,
                0,
                PCWSTR::null(),
            )
            .unwrap();
        }
    }

    fn top_titles(hmenu: HMENU) -> Vec<String> {
        unsafe {
            let n = menu_item_count(hmenu);
            (0..n)
                .filter(|&i| !is_separator_at(hmenu, i))
                .map(|i| {
                    let mut mii = MENUITEMINFOW {
                        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_STRING,
                        ..Default::default()
                    };
                    GetMenuItemInfoW(hmenu, i, true, &mut mii).unwrap();
                    let mut buf = vec![0u16; (mii.cch as usize) + 2];
                    mii.cch = buf.len() as u32;
                    mii.dwTypeData = PWSTR(buf.as_mut_ptr());
                    GetMenuItemInfoW(hmenu, i, true, &mut mii).unwrap();
                    let chars = (mii.cch as usize).min(buf.len());
                    String::from_utf16_lossy(&buf[..chars])
                })
                .collect()
        }
    }

    #[test]
    fn after_open_index_skips_separator_after_default_item() {
        unsafe {
            let hm = CreatePopupMenu().unwrap();
            append_text(hm, "打开(&O)", 1);
            append_sep(hm);
            append_text(hm, "编辑", 2);
            SetMenuDefaultItem(hm, 0, 1).unwrap();
            assert_eq!(compute_insertion_index(hm, Position::AfterOpen), 2);
            assert_eq!(compute_insertion_index(hm, Position::Top), 0);
            assert_eq!(compute_insertion_index(hm, Position::Bottom), 3);

            // 直接插入分组并加分隔线
            let sub = CreatePopupMenu().unwrap();
            insert_submenu_item(hm, 2, "压缩与解压", None, sub);
            let total = menu_item_count(hm);
            assert_eq!(total, 4);
            DestroyMenu(hm).unwrap();
        }
    }

    #[test]
    fn tidy_and_magic_removal_work() {
        unsafe {
            let hm = CreatePopupMenu().unwrap();
            append_sep(hm);
            append_sep(hm);
            append_text(hm, "7-Zip", 10);
            append_sep(hm);
            append_sep(hm);
            append_text(hm, "Bandizip", 11);
            append_sep(hm);
            tidy_submenu_separators(hm);
            assert_eq!(menu_item_count(hm), 3);
            assert_eq!(top_titles(hm), vec!["7-Zip", "Bandizip"]);

            // 带魔数的分组项可被精确移除，其他项不动
            let sub = CreatePopupMenu().unwrap();
            insert_submenu_item(hm, 0, "压缩与解压", None, sub);
            remove_existing_mg_groups(hm);
            remove_existing_mg_groups(hm); // 幂等
            assert_eq!(top_titles(hm), vec!["7-Zip", "Bandizip"]);
            DestroyMenu(hm).unwrap();
        }
    }

    #[test]
    fn command_routing_math() {
        assert_eq!(route_command_offset(1025, 512, 4), Some((2, 1)));
        assert_eq!(route_command_offset(0, 512, 4), Some((0, 0)));
        assert_eq!(route_command_offset(4096, 512, 4), None);
        assert_eq!(route_command_offset(10, 0, 4), None);
    }
}
