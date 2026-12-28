use menuglaze_core::config::Position;
use menuglaze_core::context::SceneContext;
use menuglaze_core::planner::{plan_menu, CompiledConfig, MenuItemMeta, Placement};
use windows::core::PWSTR;
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DeleteMenu, GetMenuItemCount, GetMenuItemInfoW, InsertMenuItemW, RemoveMenu,
    HMENU, MENUITEMINFOW, MENU_ITEM_MASK, MFT_SEPARATOR, MF_BYPOSITION, MIIM_BITMAP,
    MIIM_CHECKMARKS, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
};

struct RawItem {
    meta: MenuItemMeta,
    mii: MENUITEMINFOW,
    text: Vec<u16>, // NUL 结尾，供 InsertMenuItemW 使用
    is_sep: bool,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn read_item(hmenu: HMENU, pos: u32) -> Option<RawItem> {
    let mask: MENU_ITEM_MASK = MIIM_ID
        | MIIM_STRING
        | MIIM_SUBMENU
        | MIIM_FTYPE
        | MIIM_STATE
        | MIIM_DATA
        | MIIM_BITMAP
        | MIIM_CHECKMARKS;

    let mut mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: mask,
        dwTypeData: PWSTR::null(),
        cch: 0,
        ..Default::default()
    };
    if !GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_ok() {
        return None;
    }
    let len = mii.cch as usize;
    let mut text = vec![0u16; len + 1];
    mii.dwTypeData = PWSTR(text.as_mut_ptr());
    mii.cch = text.len() as u32;
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
        return None;
    }
    // 去掉尾部多余的 NUL 缓冲，仅保留有效字符 + 一个 NUL
    let real_len = mii.cch.min(text.len() as u32) as usize;
    text.truncate(real_len);
    let title = String::from_utf16_lossy(&text);
    text.push(0);
    mii.dwTypeData = PWSTR(text.as_mut_ptr());

    let is_sep = (mii.fType.0 & MFT_SEPARATOR.0) != 0;
    let has_submenu = !mii.hSubMenu.0.is_null() && mii.hSubMenu.0 != (-1isize as *mut _);
    Some(RawItem {
        meta: MenuItemMeta {
            source_pos: pos as usize,
            command_id: mii.wID,
            title,
            is_separator: is_sep,
            has_submenu,
        },
        mii,
        text,
        is_sep,
    })
}

fn clean_separators(hmenu: HMENU) {
    unsafe {
        let mut count = GetMenuItemCount(Some(hmenu));
        if count <= 0 {
            return;
        }
        // 第一遍：从底向上删除相邻分隔线（保留上面那条，删除紧邻的上一条，语义等价且倒序索引稳定）
        let mut below_is_sep = false;
        for i in (0..count).rev() {
            if let Some(it) = read_item(hmenu, i as u32) {
                if it.is_sep {
                    if below_is_sep {
                        let _ = DeleteMenu(hmenu, i as u32, MF_BYPOSITION);
                    } else {
                        below_is_sep = true;
                    }
                } else {
                    below_is_sep = false;
                }
            }
        }
        // 第二遍：清理首部分隔线
        loop {
            let n = GetMenuItemCount(Some(hmenu));
            if n <= 0 {
                return;
            }
            match read_item(hmenu, 0) {
                Some(it) if it.is_sep => {
                    let _ = DeleteMenu(hmenu, 0, MF_BYPOSITION);
                }
                _ => break,
            }
        }
        // 第三遍：清理尾部分隔线
        loop {
            count = GetMenuItemCount(Some(hmenu));
            if count <= 0 {
                return;
            }
            let last = (count - 1) as u32;
            match read_item(hmenu, last) {
                Some(it) if it.is_sep => {
                    let _ = DeleteMenu(hmenu, last, MF_BYPOSITION);
                }
                _ => break,
            }
        }
    }
}

fn make_submenu_mii(sub: HMENU, title_buf: &mut [u16]) -> MENUITEMINFOW {
    MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_ID | MIIM_STRING | MIIM_SUBMENU,
        wID: 0, // 纯容器子菜单，命令不路由到此 ID
        hSubMenu: sub,
        dwTypeData: PWSTR(title_buf.as_mut_ptr()),
        ..Default::default()
    }
}

fn make_separator_mii() -> MENUITEMINFOW {
    MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE,
        fType: MFT_SEPARATOR,
        wID: 0,
        ..Default::default()
    }
}

/// 就地对 Explorer 构建好的 hMenu 执行分组整理。不改变任何保留项的 command_id 与 hSubMenu。
pub fn apply_plan_to_menu(hmenu: HMENU, cfg: &CompiledConfig, scene: &SceneContext, shift: bool) {
    unsafe {
        if hmenu.0.is_null() {
            return;
        }
        let count = GetMenuItemCount(Some(hmenu));
        if count <= 0 {
            return;
        }

        let mut snapshots: Vec<RawItem> = Vec::with_capacity(count as usize);
        for i in 0..count as u32 {
            match read_item(hmenu, i) {
                Some(it) => snapshots.push(it),
                None => return, // 快照不完整则不冒然整理，直接放行原菜单
            }
        }
        let metas: Vec<MenuItemMeta> = snapshots.iter().map(|r| r.meta.clone()).collect();
        let plan = plan_menu(&metas, cfg, scene, shift);

        // 快路径：没有任何移动或隐藏，菜单保持 100% 原样
        if plan.groups.is_empty() && plan.placements.iter().all(|p| *p == Placement::Keep) {
            return;
        }

        // 1. 倒序删除 Hide 项（DeleteMenu 同时销毁其子菜单句柄，零泄漏）
        let mut is_kept = vec![true; snapshots.len()];
        for pos in (0..snapshots.len()).rev() {
            if plan.placements[pos] == Placement::Hide {
                let _ = DeleteMenu(hmenu, pos as u32, MF_BYPOSITION);
                is_kept[pos] = false;
            }
        }

        // 2. 计算剩余项当前索引，并倒序 RemoveMenu 摘除所有 MoveTo 项（保留其 hSubMenu 与 dwItemData）
        let mut cur_pos_of = vec![0u32; snapshots.len()];
        let mut cur = 0u32;
        for i in 0..snapshots.len() {
            if is_kept[i] {
                cur_pos_of[i] = cur;
                cur += 1;
            }
        }

        let mut to_detach: Vec<usize> = (0..snapshots.len())
            .filter(|&i| matches!(plan.placements[i], Placement::MoveTo(_)))
            .collect();
        to_detach.sort_by_key(|&i| std::cmp::Reverse(cur_pos_of[i]));
        for i in to_detach {
            let _ = RemoveMenu(hmenu, cur_pos_of[i], MF_BYPOSITION);
        }

        // 3. 为存活分组创建 HMENU（先全部创建，再挂父子，兼容声明顺序任意）
        let mut group_menus: Vec<HMENU> = Vec::with_capacity(plan.groups.len());
        for _ in &plan.groups {
            match CreatePopupMenu() {
                Ok(m) => group_menus.push(m),
                Err(_) => {
                    // 极端资源不足：已摘除项无法安全放回？实际上可以放回 hMenu 末尾，下面 fallback 处理
                    group_menus.clear();
                    break;
                }
            }
        }

        if group_menus.len() != plan.groups.len() {
            // 回滚兜底：把所有已摘除项原样按原顺序插回 hMenu 末尾（command_id 不变），保证条目零丢失
            for i in (0..snapshots.len())
                .filter(|&i| is_kept[i] && matches!(plan.placements[i], Placement::MoveTo(_)))
            {
                let mut mii = snapshots[i].mii;
                mii.dwTypeData = PWSTR(snapshots[i].text.as_mut_ptr());
                let _ = InsertMenuItemW(hmenu, GetMenuItemCount(Some(hmenu)) as u32, true, &mii);
            }
            for m in group_menus {
                // 回收已创建的空弹出菜单，避免句柄泄漏（DestroyMenu 仅限我们自己刚 Create 的）
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyMenu(m);
            }
            return;
        }

        // 把分组之间的父子关系挂好（子分组先插入父分组）
        let mut top_level_groups: Vec<usize> = Vec::new();
        for gi in 0..plan.groups.len() {
            let mut title_buf = wide_null(&plan.groups[gi].title);
            match plan.groups[gi].parent {
                Some(parent_gi) if parent_gi < group_menus.len() => {
                    let mii = make_submenu_mii(group_menus[gi], &mut title_buf);
                    let pos = GetMenuItemCount(Some(group_menus[parent_gi])) as u32;
                    let _ = InsertMenuItemW(group_menus[parent_gi], pos, true, &mii);
                }
                _ => top_level_groups.push(gi),
            }
        }

        // 把移动项按原相对顺序插入所属分组
        let group_items = plan.group_items(&plan.placements);
        for (gi, item_indices) in group_items.iter().enumerate() {
            for &src_i in item_indices {
                let mut mii = snapshots[src_i].mii;
                mii.dwTypeData = PWSTR(snapshots[src_i].text.as_mut_ptr());
                let pos = GetMenuItemCount(Some(group_menus[gi])) as u32;
                let _ = InsertMenuItemW(group_menus[gi], pos, true, &mii);
            }
        }

        // 4. 顶层分组挂入 hMenu：Top 放最前（保持配置顺序），Bottom 放最后（保持配置顺序）
        let top_groups: Vec<usize> = top_level_groups
            .iter()
            .copied()
            .filter(|&gi| plan.groups[gi].position == Position::Top)
            .collect();
        let bottom_groups: Vec<usize> = top_level_groups
            .iter()
            .copied()
            .filter(|&gi| plan.groups[gi].position == Position::Bottom)
            .collect();

        for &gi in top_groups.iter().rev() {
            let mut title_buf = wide_null(&plan.groups[gi].title);
            let mii = make_submenu_mii(group_menus[gi], &mut title_buf);
            let _ = InsertMenuItemW(hmenu, 0, true, &mii);
        }
        if !top_groups.is_empty() {
            let sep = make_separator_mii();
            let n = GetMenuItemCount(Some(hmenu)) as u32;
            let insert_at = top_groups.len() as u32;
            if insert_at < n {
                let _ = InsertMenuItemW(hmenu, insert_at, true, &sep);
            }
        }

        if !bottom_groups.is_empty() {
            // 在底部组前加一个分隔线，再由清理函数去掉多余分隔线
            let n_before = GetMenuItemCount(Some(hmenu));
            if n_before > 0 {
                let sep = make_separator_mii();
                let _ = InsertMenuItemW(hmenu, n_before as u32, true, &sep);
            }
            for &gi in &bottom_groups {
                let mut title_buf = wide_null(&plan.groups[gi].title);
                let mii = make_submenu_mii(group_menus[gi], &mut title_buf);
                let pos = GetMenuItemCount(Some(hmenu)) as u32;
                let _ = InsertMenuItemW(hmenu, pos, true, &mii);
            }
        }

        // 5. 清理顶层与我们新建分组内的冗余分隔线（不进入第三方原生子菜单内部）
        clean_separators(hmenu);
        for &gm in &group_menus {
            clean_separators(gm);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menuglaze_core::config::parse_and_validate_toml;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyMenu, MENU_ITEM_MASK};

    unsafe fn add_test_item(hmenu: HMENU, title: &str, id: u32, sub: Option<HMENU>, data: usize) {
        let mut buf: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let sub_mask = if sub.is_some() {
            MIIM_SUBMENU
        } else {
            MENU_ITEM_MASK(0)
        };
        let mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STRING | MIIM_DATA | sub_mask,
            wID: id,
            hSubMenu: sub.unwrap_or(HMENU(std::ptr::null_mut())),
            dwItemData: data,
            dwTypeData: PWSTR(buf.as_mut_ptr()),
            ..Default::default()
        };
        InsertMenuItemW(hmenu, 0xFFFF_FFFF, true, &mii).expect("insert test item");
    }

    unsafe fn add_test_sep(hmenu: HMENU) {
        let mii = make_separator_mii();
        InsertMenuItemW(hmenu, 0xFFFF_FFFF, true, &mii).expect("insert sep");
    }

    fn collect_tree_ids(hmenu: HMENU, out: &mut Vec<u32>) {
        unsafe {
            let n = GetMenuItemCount(Some(hmenu));
            let mut prev_sep = false;
            for i in 0..n {
                let it = read_item(hmenu, i as u32).unwrap();
                assert!(!(prev_sep && it.is_sep), "出现了相邻重复分隔线");
                prev_sep = it.is_sep;
                if !it.is_sep {
                    out.push(it.mii.wID);
                }
                if !it.mii.hSubMenu.0.is_null() {
                    collect_tree_ids(it.mii.hSubMenu, out);
                }
            }
        }
    }

    fn make_sample_menu() -> HMENU {
        unsafe {
            let root = CreatePopupMenu().unwrap();
            add_test_item(root, "打开(&O)", 100, None, 0);
            add_test_item(root, "编辑", 101, None, 0);
            add_test_sep(root);
            let sub = CreatePopupMenu().unwrap();
            add_test_item(sub, "解压到当前文件夹", 201, None, 0);
            add_test_item(sub, "解压到指定目录", 202, None, 0);
            add_test_item(root, "7-Zip", 200, Some(sub), 0xABCD);
            add_test_item(root, "上传到百度网盘", 300, None, 0);
            add_test_sep(root);
            add_test_sep(root);
            add_test_item(root, "属性(&R)", 400, None, 0x1234);
            root
        }
    }

    fn test_cfg() -> menuglaze_core::CompiledConfig {
        let cfg = parse_and_validate_toml(
            r#"
[[groups]]
id = "compress"
title = "压缩与解压"
position = "top"
[[groups]]
id = "cloud"
title = "网盘与分享"
position = "top"

[[rules]]
match = "7-Zip"
group = "compress"
action = "move"
[[rules]]
match = "百度网盘"
group = "cloud"
action = "move"
[[rules]]
match = "编辑"
action = "hide"
"#,
        )
        .unwrap();
        menuglaze_core::CompiledConfig::new(&cfg)
    }

    #[test]
    fn winmenu_in_place_group_hide_shift_and_idempotency() {
        let cfg = test_cfg();
        let scene = SceneContext::file_single(".zip");

        unsafe {
            let hmenu = make_sample_menu();
            let orig_n = GetMenuItemCount(Some(hmenu));

            // Shift 按下：完全透传，一项都不动
            apply_plan_to_menu(hmenu, &cfg, &scene, true);
            assert_eq!(GetMenuItemCount(Some(hmenu)), orig_n);

            // 正常整理
            apply_plan_to_menu(hmenu, &cfg, &scene, false);
            let mut all_ids = Vec::new();
            collect_tree_ids(hmenu, &mut all_ids);
            for expected in [100, 200, 201, 202, 300, 400] {
                assert!(all_ids.contains(&expected), "丢失原有命令 ID {}", expected);
            }
            assert!(!all_ids.contains(&101), "隐藏项 101 仍存在");

            // 顶层第一项应为「压缩与解压」且为子菜单
            let first = read_item(hmenu, 0).unwrap();
            assert_eq!(first.meta.title, "压缩与解压");
            assert!(first.meta.has_submenu);
            // 子菜单内部 201/202 与 dwItemData 保留验证
            let mut sub_ids = Vec::new();
            collect_tree_ids(first.mii.hSubMenu, &mut sub_ids);
            assert_eq!(
                sub_ids,
                vec![200, 201, 202],
                "7-Zip 整体连同其完整子菜单被移入压缩分组"
            );

            // 检查属性 dwItemData 完整保留、无首尾/相邻分隔线
            let n = GetMenuItemCount(Some(hmenu));
            let mut found_data = false;
            for i in 0..n {
                let it = read_item(hmenu, i as u32).unwrap();
                assert!(
                    !(i == 0 && it.is_sep) && !(i == n - 1 && it.is_sep),
                    "存在首尾分隔线"
                );
                if it.mii.wID == 400 {
                    assert_eq!(it.mii.dwItemData, 0x1234);
                    found_data = true;
                }
            }
            assert!(found_data);

            // 幂等：再次整理结果完全一致
            let count_after_first = GetMenuItemCount(Some(hmenu));
            let mut first_ids = Vec::new();
            collect_tree_ids(hmenu, &mut first_ids);
            apply_plan_to_menu(hmenu, &cfg, &scene, false);
            assert_eq!(GetMenuItemCount(Some(hmenu)), count_after_first);
            let mut second_ids = Vec::new();
            collect_tree_ids(hmenu, &mut second_ids);
            first_ids.sort();
            second_ids.sort();
            assert_eq!(first_ids, second_ids);

            DestroyMenu(hmenu).unwrap();
        }
    }
}
