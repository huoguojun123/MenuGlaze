//! v0.2 懒加载会话与菜单代理：
//! - QueryContextMenu：插入带图标/干净分隔线的分组项（不占命令 ID），为后续懒加载与补回项预留命令 ID 区间。
//! - WM_INITMENUPOPUP：鼠标悬停首次展开某分组子菜单时，才 CoCreateInstance + Initialize + QueryContextMenu 对应第三方扩展。
//! - InvokeCommand / GetCommandString / HandleMenuMsg(2)：把命令与自绘消息路由回对应的第三方 IContextMenu。
//! - Shift / action="block"：首屏同步加载被 Blocked 跳过的项并直接插入顶层，功能与逃生舱完整保留。

use crate::{hook, icons, registry};
use menuglaze_core::config::{Config, GroupConfig, Position};
use menuglaze_core::context::SceneContext;
use menuglaze_core::lazy_plan::{
    candidate_applies_to_scene, desired_blocked_clsids, normalize_clsid, plan_lazy,
};
use menuglaze_core::unified::{plan_root_decision, top_handler_protect_patterns, RootDecision};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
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
    HMENU, MENUITEMINFOW, MFS_DEFAULT, MFT_OWNERDRAW, MFT_SEPARATOR, MF_BYPOSITION, MIIM_BITMAP,
    MIIM_CHECKMARKS, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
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
    /// 根菜单首帧前整理所需的上下文
    pub cfg: Arc<Config>,
    pub scene: SceneContext,
    pub root_hmenu: usize,
    pub root_arranged: bool,
    /// 分组 id -> 子菜单 HMENU 值
    pub group_submenus: HashMap<String, isize>,
    /// 子菜单 HMENU 值 -> 其父菜单 HMENU 值（根分组为 root_hmenu）
    pub group_parents: HashMap<usize, usize>,
    /// 下一个分组根菜单项专用非零命令 ID（落在所有懒加载 handler 区间之后，绝不串号）
    pub next_group_wid: u32,
    /// 原生保留在顶层的第三方 handler 标题模式（首帧极简整理时保护不误搬）
    pub protect_pats: Vec<Vec<String>>,
}

impl LazySession {
    fn alloc_group_wid(&mut self) -> u32 {
        let w = self.next_group_wid.max(1);
        self.next_group_wid = w.saturating_add(1);
        w
    }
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
    w_id: u32,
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
        // 必须分配预留区间内唯一非零 wID：wID=0 会被 CDefContextMenu 的 WM_INITMENUPOPUP 后处理视为无效/重复命令，导致文字与图标被绘制为禁用灰色。
        wID: w_id.max(1),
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

    // 共享外壳组件（兼任图标角标/拷贝钩子）不会被写入 Blocked，保持 Explorer 原生加载，不进懒加载也不重复补回
    let candidates: Vec<_> = registry::enumerate_context_handlers()
        .into_iter()
        .filter(|c| !registry::clsid_is_shared_shell_component(&normalize_clsid(&c.clsid)))
        .collect();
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
    // Shift 全量模式也只补回当前场景注册作用域匹配的 handler（不把 Directory 专用项塞到文件顶层）
    let shift_clsids: Vec<String> = if is_shift {
        desired_blocked_clsids(&candidates, &cfg)
            .into_iter()
            .filter(|cid| {
                candidates.iter().any(|c| {
                    normalize_clsid(&c.clsid) == *cid
                        && candidate_applies_to_scene(&c.scope, scene.kind)
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let total_handlers = if is_shift {
        shift_clsids.len()
    } else if let Some(p) = &plan {
        p.top_level_fallback.len() + p.group_handlers.iter().map(|v| v.len()).sum::<usize>()
    } else {
        0
    };
    let est_groups = if is_shift { 0 } else { cfg.groups.len() };
    let total_units = total_handlers.saturating_add(est_groups);
    let per_span = if total_units == 0 {
        DEFAULT_PER_SPAN
    } else {
        (available / total_units as u32).clamp(MIN_PER_SPAN, DEFAULT_PER_SPAN)
    };
    let protect_pats = if is_shift {
        Vec::new()
    } else {
        top_handler_protect_patterns(&candidates, &cfg)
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
        cfg: cfg.clone(),
        scene: scene.clone(),
        root_hmenu: hmenu.0 as usize,
        root_arranged: is_shift,
        group_submenus: HashMap::new(),
        group_parents: HashMap::new(),
        next_group_wid: idcmdfirst.max(1),
        protect_pats,
    };

    if is_shift {
        // Shift 全量逃生舱：同步加载被 Blocked 跳过的扩展，直接插到顶层
        let start_pos_shift = indexmenu.min(unsafe { menu_item_count(hmenu) });
        let mut pos = indexmenu;
        for clsid in shift_clsids {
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

    // 3. 预创建全部声明分组的子菜单（极小开销），首帧前把命中的项统一搬入并自底向上裁掉空组，
    //    这样 entries/极简默认/rules 引用的任何目标分组都保证存在且不会漏目标。
    let wanted_ids: HashSet<String> = cfg.groups.iter().map(|g| g.id.clone()).collect();

    let mut group_hm_by_id: HashMap<String, HMENU> = HashMap::new();
    for g in &cfg.groups {
        if !wanted_ids.contains(&g.id) {
            continue;
        }
        let Ok(hm) = (unsafe { CreatePopupMenu() }) else {
            continue;
        };
        let handlers: Vec<LazySlot> = plan
            .groups
            .iter()
            .position(|pg| pg.id == g.id)
            .map(|pi| {
                plan.group_handlers[pi]
                    .iter()
                    .map(|c| LazySlot {
                        clsid: c.clsid.clone(),
                        slot: session.alloc_slot(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        session.groups.insert(
            hm.0 as usize,
            GroupRuntime {
                handlers,
                loaded: false,
            },
        );
        session.group_submenus.insert(g.id.clone(), hm.0 as isize);
        group_hm_by_id.insert(g.id.clone(), hm);
    }

    // 所有 handler 槽位已分配完毕：分组项命令 ID 从 handler 预留区间末端之后连续分配（唯一非零且不重叠）
    session.next_group_wid = idcmdfirst
        .saturating_add((session.next_slot as u32).saturating_mul(per_span))
        .max(1);

    // 先挂嵌套子分组到父分组菜单内
    for g in &cfg.groups {
        if let Some(pid) = &g.parent {
            if let (Some(&chm), Some(&phm)) = (group_hm_by_id.get(&g.id), group_hm_by_id.get(pid)) {
                let pos = unsafe { menu_item_count(phm) };
                let icon = icons::menu_icon_for(g.icon.as_deref());
                let wid = session.alloc_group_wid();
                insert_submenu_item(phm, pos, wid, &g.title, icon, chm);
                session.group_parents.insert(chm.0 as usize, phm.0 as usize);
            }
        }
    }

    // 顶层分组按 Top -> AfterOpen -> Bottom 顺序成块插入，每块上下各一条干净分隔线
    for position in [Position::Top, Position::AfterOpen, Position::Bottom] {
        let groups_for_pos: Vec<&GroupConfig> = cfg
            .groups
            .iter()
            .filter(|g| {
                group_hm_by_id.contains_key(&g.id) && g.parent.is_none() && g.position == position
            })
            .collect();
        if groups_for_pos.is_empty() {
            continue;
        }
        let base = compute_insertion_index(hmenu, position);
        for (k, g) in groups_for_pos.iter().enumerate() {
            let hm = group_hm_by_id[&g.id];
            let icon = icons::menu_icon_for(g.icon.as_deref());
            let wid = session.alloc_group_wid();
            insert_submenu_item(hmenu, base + k as u32, wid, &g.title, icon, hm);
            session
                .group_parents
                .insert(hm.0 as usize, hmenu.0 as usize);
        }
        let n = groups_for_pos.len() as u32;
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

    session.reserved = (session.next_group_wid.saturating_sub(idcmdfirst))
        .max((session.next_slot as u32).saturating_mul(per_span));
    let reserved = session.reserved;
    let has_groups = !session.groups.is_empty();
    let need_root_arrange = cfg.minimal.enabled || !cfg.entries.is_empty() || !cfg.rules.is_empty();
    SESSION.with(|s| *s.borrow_mut() = Some(session));

    if has_groups || need_root_arrange {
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

/// 读取菜单项文字；第二个返回值表示该项是否带可读文本（非分隔线/无字符串项）。
unsafe fn read_menu_text(hmenu: HMENU, pos: u32) -> String {
    let mut mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_STRING,
        ..Default::default()
    };
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
        return String::new();
    }
    let mut buf = vec![0u16; (mii.cch as usize) + 2];
    mii.cch = buf.len() as u32;
    mii.dwTypeData = PWSTR(buf.as_mut_ptr());
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
        return String::new();
    }
    let len = (mii.cch as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 完整读取一个菜单项用于跨父菜单搬运：连同 fType/fState/wID/hSubMenu/hbmp*/dwItemData 与原字符串一起保留。
/// 字符串缓冲区随返回值一起返回，InsertMenuItemW 调用期间保持存活。
unsafe fn read_full_item(hmenu: HMENU, pos: u32) -> Option<(MENUITEMINFOW, Vec<u16>)> {
    let base_mask = MIIM_FTYPE
        | MIIM_STATE
        | MIIM_ID
        | MIIM_SUBMENU
        | MIIM_CHECKMARKS
        | MIIM_DATA
        | MIIM_BITMAP;
    let base = item_info(hmenu, pos, base_mask)?;
    let is_sep = (base.fType.0 & MFT_SEPARATOR.0) != 0;
    let owner_draw = (base.fType.0 & MFT_OWNERDRAW.0) != 0;
    let mut full_mask = base_mask;
    let mut buf: Vec<u16> = Vec::new();

    if !is_sep && !owner_draw {
        if let Some(tm) = item_info(hmenu, pos, MIIM_STRING) {
            buf = vec![0u16; (tm.cch as usize) + 2];
            let mut sm = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING,
                cch: buf.len() as u32,
                dwTypeData: PWSTR(buf.as_mut_ptr()),
                ..Default::default()
            };
            if GetMenuItemInfoW(hmenu, pos, true, &mut sm).is_ok() {
                let n = (sm.cch as usize).min(buf.len());
                buf.truncate(n);
                buf.push(0);
                full_mask |= MIIM_STRING;
            } else {
                buf.clear();
            }
        }
    }

    let mut out = base;
    out.fMask = full_mask;
    out.cch = 0;
    out.dwTypeData = if (full_mask.0 & MIIM_STRING.0) != 0 {
        PWSTR(buf.as_mut_ptr())
    } else {
        PWSTR::null()
    };
    Some((out, buf))
}

/// 将根菜单重排为整洁的两段式：保留在顶层的原生项（原相对顺序）→ 单条分隔线 → 所有存活分组（按 cfg.groups 顺序，
/// position=bottom 的组排在分组段末尾）。中间原有的零散分隔线被清除，分组不再穿插在系统项之间。
/// 全程使用 RemoveMenu（不销毁子菜单/位图句柄）+ 完整快照回插，原 wID/hSubMenu/hbmpItem/dwItemData 完整保留。
unsafe fn reorder_root_blocks(root: HMENU, group_rank: &HashMap<usize, (bool, usize)>) {
    unsafe {
        let n = menu_item_count(root);
        if n == 0 {
            return;
        }
        let mut top_items: Vec<(MENUITEMINFOW, Vec<u16>)> = Vec::new();
        let mut group_items: Vec<(u8, usize, MENUITEMINFOW, Vec<u16>)> = Vec::new();

        for i in 0..n {
            let Some(meta) = item_info(root, i, MIIM_FTYPE | MIIM_SUBMENU | MIIM_DATA) else {
                continue;
            };
            if (meta.fType.0 & MFT_SEPARATOR.0) != 0 {
                continue; // 原分隔线全部丢弃，稍后按块结构重建
            }
            let is_mg = meta.dwItemData == MG_GROUP_MAGIC;
            if is_mg {
                let sub_raw = meta.hSubMenu.0 as usize;
                let (is_bottom, idx) = group_rank
                    .get(&sub_raw)
                    .copied()
                    .unwrap_or((false, usize::MAX));
                if let Some((mii, buf)) = read_full_item(root, i) {
                    group_items.push((if is_bottom { 1 } else { 0 }, idx, mii, buf));
                }
            } else if let Some((mii, buf)) = read_full_item(root, i) {
                top_items.push((mii, buf));
            }
        }

        if group_items.is_empty() {
            // 没有分组时无需动顶层顺序（只整理分隔线即可）
            return;
        }

        group_items.sort_by_key(|(b, idx, _, _)| (*b, *idx));
        let has_top = !top_items.is_empty();
        let mut seq: Vec<(MENUITEMINFOW, Vec<u16>)> = top_items;
        if has_top {
            let sep = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE,
                fType: MFT_SEPARATOR,
                ..Default::default()
            };
            seq.push((sep, Vec::new()));
        }
        for (_, _, mii, buf) in group_items {
            seq.push((mii, buf));
        }

        // 移除全部旧根项（RemoveMenu 不销毁子菜单与位图句柄）
        for i in (0..menu_item_count(root)).rev() {
            let _ = RemoveMenu(root, i, MF_BYPOSITION);
        }
        for (i, (mii, buf)) in seq.iter_mut().enumerate() {
            mii.cch = 0;
            if (mii.fMask.0 & MIIM_STRING.0) != 0 {
                mii.dwTypeData = PWSTR(buf.as_mut_ptr());
            } else {
                mii.dwTypeData = PWSTR::null();
            }
            let _ = InsertMenuItemW(root, i as u32, true, mii);
        }
    }
}

/// 在菜单窗口处理根菜单 WM_INITMENUPOPUP 之前执行（首帧前整理，零闪烁）：
/// 1. 按 [[rules]] 对根菜单顶层静态项做 Move/Hide，Move 保留原 wID、图标、子菜单与状态（Explorer 原生命令执行不变）；
/// 2. 清理各分组子菜单分隔线；
/// 3. 自底向上裁剪最终为空的分组（既无子项又无待懒加载 handler），父菜单项一并移除并销毁其子菜单句柄；
/// 4. 精修根菜单分隔线（折叠相邻、去首尾孤立）。
fn arrange_root_menu(root: HMENU, cfg: &Config, scene: &SceneContext) {
    unsafe {
        let count = menu_item_count(root);
        let mut metas = Vec::with_capacity(count as usize);
        let mut flags = Vec::with_capacity(count as usize); // (is_sep, is_mg_group)

        for i in 0..count {
            let mii = item_info(root, i, MIIM_FTYPE | MIIM_ID | MIIM_SUBMENU | MIIM_DATA)
                .unwrap_or_default();
            let is_sep = (mii.fType.0 & MFT_SEPARATOR.0) != 0;
            let is_mg = mii.dwItemData == MG_GROUP_MAGIC;
            let title = if is_sep {
                String::new()
            } else {
                read_menu_text(root, i)
            };
            metas.push((mii.wID, title));
            flags.push((is_sep, is_mg));
        }

        if !metas.is_empty() {
            let sub_map: HashMap<String, HMENU> = SESSION.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|sess| {
                        sess.group_submenus
                            .iter()
                            .map(|(k, &v)| (k.clone(), HMENU(v as *mut core::ffi::c_void)))
                            .collect()
                    })
                    .unwrap_or_default()
            });
            let protect_pats: Vec<Vec<String>> = SESSION.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|sess| sess.protect_pats.clone())
                    .unwrap_or_default()
            });

            // 正序处理并用 removed_offset 补偿已移除项数，保证搬进同一分组的静态项维持原本先后顺序
            let mut removed_offset: u32 = 0;
            for i in 0..metas.len() {
                if flags[i].0 || flags[i].1 {
                    continue;
                }
                let pos = i as u32 - removed_offset;
                let is_default = item_info(root, pos, MIIM_STATE)
                    .map(|m| (m.fState.0 & MFS_DEFAULT.0) != 0)
                    .unwrap_or(false);
                let decision = plan_root_decision(
                    metas[i].0,
                    is_default,
                    &metas[i].1,
                    cfg,
                    scene,
                    &protect_pats,
                );
                match decision {
                    RootDecision::Keep => {}
                    RootDecision::Hide => {
                        if RemoveMenu(root, pos, MF_BYPOSITION).is_ok() {
                            removed_offset += 1;
                        }
                    }
                    RootDecision::MoveTo(ref gid) => {
                        let Some(&target_sub) = sub_map.get(gid.as_str()) else {
                            continue;
                        };
                        if target_sub.0.is_null() {
                            continue;
                        }
                        if let Some((mut mii, mut str_buf)) = read_full_item(root, pos) {
                            if RemoveMenu(root, pos, MF_BYPOSITION).is_ok() {
                                mii.cch = 0;
                                if (mii.fMask.0 & MIIM_STRING.0) != 0 {
                                    mii.dwTypeData = PWSTR(str_buf.as_mut_ptr());
                                } else {
                                    mii.dwTypeData = PWSTR::null();
                                }
                                let dest_pos = menu_item_count(target_sub);
                                if InsertMenuItemW(target_sub, dest_pos, true, &mii).is_ok() {
                                    removed_offset += 1;
                                } else if InsertMenuItemW(root, pos, true, &mii).is_err() {
                                    removed_offset += 1; // 极端失败兜底也插不回时才算真移除
                                }
                            }
                        }
                    }
                }
            }

            for &sub in sub_map.values() {
                tidy_submenu_separators(sub);
            }

            // 自底向上裁剪空分组（多轮直到没有可裁项，兼容多级嵌套）
            for _round in 0..8 {
                let mut to_remove: Vec<(usize, usize)> = Vec::new();
                SESSION.with(|s| {
                    let b = s.borrow();
                    if let Some(sess) = b.as_ref() {
                        for (&hm_ptr, gr) in &sess.groups {
                            let sub = HMENU(hm_ptr as *mut core::ffi::c_void);
                            if gr.handlers.is_empty() && menu_item_count(sub) == 0 {
                                let parent_raw = sess
                                    .group_parents
                                    .get(&hm_ptr)
                                    .copied()
                                    .unwrap_or(root.0 as usize);
                                to_remove.push((hm_ptr, parent_raw));
                            }
                        }
                    }
                });
                if to_remove.is_empty() {
                    break;
                }
                SESSION.with(|s| {
                    let mut b = s.borrow_mut();
                    if let Some(sess) = b.as_mut() {
                        for (hm_ptr, parent_raw) in to_remove {
                            let sub = HMENU(hm_ptr as *mut core::ffi::c_void);
                            let parent = HMENU(parent_raw as *mut core::ffi::c_void);
                            let mut found_pos: Option<u32> = None;
                            for p in 0..menu_item_count(parent) {
                                if let Some(pm) = item_info(parent, p, MIIM_SUBMENU) {
                                    if pm.hSubMenu.0 == sub.0 {
                                        found_pos = Some(p);
                                        break;
                                    }
                                }
                            }
                            if let Some(p) = found_pos {
                                let _ = RemoveMenu(parent, p, MF_BYPOSITION);
                            }
                            let _ = DestroyMenu(sub);
                            sess.groups.remove(&hm_ptr);
                            sess.group_parents.remove(&hm_ptr);
                            sess.group_submenus.retain(|_, v| *v as usize != hm_ptr);
                        }
                    }
                });
            }
        }

        // 首屏布局重排：核心/保留项聚顶，分组集中成块按配置顺序排列，杜绝分组穿插在系统项之间
        let group_rank: HashMap<usize, (bool, usize)> = SESSION.with(|s| {
            let mut out = HashMap::new();
            if let Some(sess) = s.borrow().as_ref() {
                for (idx, g) in cfg.groups.iter().enumerate() {
                    if let Some(&sub_raw) = sess.group_submenus.get(&g.id) {
                        out.insert(sub_raw as usize, (g.position == Position::Bottom, idx));
                    }
                }
            }
            out
        });
        reorder_root_blocks(root, &group_rank);
        tidy_submenu_separators(root);
    }
}

/// 若根菜单首帧整理尚未执行且当前弹出的是根菜单或某个分组子菜单，则先执行一次根菜单整理。
fn ensure_root_arranged(hmenu: HMENU) {
    let target = SESSION.with(|s| {
        let mut b = s.borrow_mut();
        let sess = b.as_mut()?;
        let hm_raw = hmenu.0 as usize;
        if !sess.root_arranged && (sess.root_hmenu == hm_raw || sess.groups.contains_key(&hm_raw)) {
            sess.root_arranged = true;
            Some((sess.root_hmenu, sess.cfg.clone(), sess.scene.clone()))
        } else {
            None
        }
    });
    if let Some((root_raw, cfg, scene)) = target {
        BUSY.with(|b| b.set(true));
        arrange_root_menu(HMENU(root_raw as *mut core::ffi::c_void), &cfg, &scene);
        BUSY.with(|b| b.set(false));
    }
}

/// 由 WH_CALLWNDPROC 钩子调用：根菜单首帧先整理静态归类与空组裁剪；分组子菜单首次展开时即时懒加载 handler。
pub fn on_init_menu_popup(hmenu: HMENU) {
    if BUSY.with(|b| b.get()) {
        return;
    }
    ensure_root_arranged(hmenu);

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

    // 若分组内已通过 [[rules]] 归入静态项，则在静态项与懒加载项之间加一条分隔线（tidy 会自动合并/去尾）
    let existing_cnt = unsafe { menu_item_count(hmenu) };
    if existing_cnt > 0 && !handlers.is_empty() {
        insert_separator(hmenu, existing_cnt);
    }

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
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, SetMenuDefaultItem, SetMenuItemInfoW, MF_STRING,
    };

    fn append_text(hmenu: HMENU, text: &str, id: usize) {
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            AppendMenuW(hmenu, MF_STRING, id, PCWSTR(w.as_ptr())).unwrap();
        }
    }

    fn append_mg_group_item(hmenu: HMENU, text: &str, id: usize, sub: HMENU) {
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING | MIIM_SUBMENU | MIIM_ID | MIIM_DATA,
            wID: id as u32,
            hSubMenu: sub,
            dwItemData: MG_GROUP_MAGIC,
            dwTypeData: PWSTR(w.as_ptr() as *mut u16),
            ..Default::default()
        };
        unsafe {
            InsertMenuItemW(hmenu, menu_item_count(hmenu), true, &mii).unwrap();
        }
    }

    #[test]
    fn root_reorder_puts_kept_items_before_contiguous_groups() {
        unsafe {
            let root = CreatePopupMenu().unwrap();
            let sub_a = CreatePopupMenu().unwrap();
            let sub_b = CreatePopupMenu().unwrap();
            let sub_more = CreatePopupMenu().unwrap();
            append_text(root, "打开", 101);
            append_mg_group_item(root, "更多工具", 9002, sub_more);
            append_sep(root);
            append_text(root, "打开方式", 102);
            append_sep(root);
            append_sep(root);
            append_mg_group_item(root, "压缩与解压", 9001, sub_a);
            append_mg_group_item(root, "网盘与同步", 9003, sub_b);
            append_text(root, "剪切", 103);

            let mut rank = HashMap::new();
            rank.insert(sub_a.0 as usize, (false, 0usize));
            rank.insert(sub_b.0 as usize, (false, 1usize));
            rank.insert(sub_more.0 as usize, (true, 6usize));

            reorder_root_blocks(root, &rank);
            assert_eq!(menu_item_count(root), 7);
            let seq: Vec<String> = (0..menu_item_count(root))
                .map(|i| {
                    if is_separator_at(root, i) {
                        "---".to_string()
                    } else {
                        read_menu_text(root, i)
                    }
                })
                .collect();
            assert_eq!(
                seq,
                vec![
                    "打开",
                    "打开方式",
                    "剪切",
                    "---",
                    "压缩与解压",
                    "网盘与同步",
                    "更多工具"
                ]
            );
            // 子菜单句柄与自定义数据完好保留（未被 RemoveMenu 销毁）
            let g_sub = item_info(root, 4, MIIM_SUBMENU | MIIM_DATA | MIIM_ID).unwrap();
            assert_eq!(g_sub.hSubMenu.0, sub_a.0);
            assert_eq!(g_sub.wID, 9001);
            let _ = DestroyMenu(root);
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
            insert_submenu_item(hm, 2, 901, "压缩与解压", None, sub);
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
            insert_submenu_item(hm, 0, 902, "压缩与解压", None, sub);
            remove_existing_mg_groups(hm);
            remove_existing_mg_groups(hm); // 幂等
            assert_eq!(top_titles(hm), vec!["7-Zip", "Bandizip"]);
            DestroyMenu(hm).unwrap();
        }
    }

    #[test]
    fn arrange_root_moves_preserving_ids_and_prunes_empty_groups() {
        unsafe {
            let root = CreatePopupMenu().unwrap();
            append_text(root, "打开(&O)", 1);
            SetMenuDefaultItem(root, 0, 1).unwrap();
            append_sep(root);

            // 静态普通项（要带原生 wID）
            append_text(root, "上传到夸克网盘", 555);
            // 静态带子菜单项（带子菜单句柄 + wID）
            let sub_tool = CreatePopupMenu().unwrap();
            append_text(sub_tool, "子命令A", 556);
            insert_submenu_item(
                root,
                menu_item_count(root),
                903,
                "分享到测试群",
                None,
                sub_tool,
            );
            // 找到它的位置改成非 MG_GROUP_MAGIC（模拟原生项）
            let n = menu_item_count(root);
            let mii = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_DATA,
                dwItemData: 0,
                ..Default::default()
            };
            SetMenuItemInfoW(root, n - 1, true, &mii).unwrap();
            // 用菜单文字 “分享到测试群” 对应的默认 wID 检查（InsertMenuItemW 默认 wID=0 时系统分配内部 ID）
            let mut wm = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID,
                ..Default::default()
            };
            GetMenuItemInfoW(root, n - 1, true, &mut wm).unwrap();
            let expected_sub_id = wm.wID;

            // 根菜单放分组项
            let sub_cloud = CreatePopupMenu().unwrap();
            insert_submenu_item(
                root,
                menu_item_count(root),
                904,
                "网盘与同步",
                None,
                sub_cloud,
            );
            let sub_empty = CreatePopupMenu().unwrap();
            insert_submenu_item(
                root,
                menu_item_count(root),
                905,
                "空分组壳",
                None,
                sub_empty,
            );
            let sub_lazy = CreatePopupMenu().unwrap();
            insert_submenu_item(
                root,
                menu_item_count(root),
                906,
                "懒加载分组",
                None,
                sub_lazy,
            );
            append_sep(root);
            append_sep(root);

            let cfg = Arc::new(
                menuglaze_core::config::parse_and_validate_toml(
                    r##"
                    [[groups]]
                    id = "cloud"
                    title = "网盘与同步"
                    [[groups]]
                    id = "empty"
                    title = "空分组壳"
                    [[groups]]
                    id = "lazy"
                    title = "懒加载分组"
                    [[rules]]
                    match = "*上传到*网盘*|*分享到测试群*|*空分组壳*"
                    action = "move"
                    group = "cloud"
                    "##,
                )
                .unwrap(),
            );
            // 注意：上面规则故意写了 *空分组壳*，验证 MG_GROUP_MAGIC 分组项自身绝不被搬走！

            let mut groups = HashMap::new();
            groups.insert(
                sub_cloud.0 as usize,
                GroupRuntime {
                    handlers: Vec::new(),
                    loaded: false,
                },
            );
            groups.insert(
                sub_empty.0 as usize,
                GroupRuntime {
                    handlers: Vec::new(),
                    loaded: false,
                },
            );
            groups.insert(
                sub_lazy.0 as usize,
                GroupRuntime {
                    handlers: vec![LazySlot {
                        clsid: "{00000000-0000-0000-0000-000000000099}".into(),
                        slot: 0,
                    }],
                    loaded: false,
                },
            );
            let mut group_submenus = HashMap::new();
            group_submenus.insert("cloud".to_string(), sub_cloud.0 as isize);
            group_submenus.insert("empty".to_string(), sub_empty.0 as isize);
            group_submenus.insert("lazy".to_string(), sub_lazy.0 as isize);
            let mut group_parents = HashMap::new();
            for hm in [sub_cloud, sub_empty, sub_lazy] {
                group_parents.insert(hm.0 as usize, root.0 as usize);
            }

            SESSION.with(|s| {
                *s.borrow_mut() = Some(LazySession {
                    pidl_folder: PidlGuard(std::ptr::null_mut()),
                    pdtobj: None,
                    hkey_progid: HKEY::default(),
                    uflags: 0,
                    idcmdfirst: 0x4000,
                    per_span: 512,
                    next_slot: 1,
                    live_handlers: vec![None],
                    groups,
                    reserved: 512,
                    cfg: cfg.clone(),
                    scene: SceneContext::file_single(".zip"),
                    root_hmenu: root.0 as usize,
                    root_arranged: true,
                    group_submenus,
                    group_parents,
                    next_group_wid: 0x7000,
                    protect_pats: Vec::new(),
                });
            });

            arrange_root_menu(root, &cfg, &SceneContext::file_single(".zip"));

            let titles = top_titles(root);
            assert_eq!(
                titles,
                vec!["打开(&O)", "网盘与同步", "懒加载分组"],
                "空分组应被裁掉，分组项不被自身规则搬走，未命中项不动"
            );
            // cloud 子菜单里有 2 个静态搬入项且 wID/hSubMenu 原样保留
            let cloud_titles = top_titles(sub_cloud);
            assert_eq!(cloud_titles, vec!["上传到夸克网盘", "分享到测试群"]);
            let cnt_cloud = menu_item_count(sub_cloud);
            let mut found_555 = false;
            let mut found_777_sub = false;
            for i in 0..cnt_cloud {
                let m = item_info(sub_cloud, i, MIIM_ID | MIIM_SUBMENU).unwrap();
                if m.wID == 555 {
                    found_555 = true;
                }
                if m.wID == expected_sub_id && m.hSubMenu.0 == sub_tool.0 {
                    found_777_sub = true;
                }
            }
            assert!(found_555 && found_777_sub, "wID 或子菜单句柄未保留");
            // session.groups 中 empty 已移除，lazy 保留
            SESSION.with(|s| {
                let b = s.borrow();
                let sess = b.as_ref().unwrap();
                assert_eq!(sess.groups.len(), 2);
            });

            SESSION.with(|s| *s.borrow_mut() = None);
            // root 销毁会连同当前挂在 root 上的子菜单句柄一起清理
            DestroyMenu(root).unwrap();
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
