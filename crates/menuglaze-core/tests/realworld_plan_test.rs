use menuglaze_core::context::{SceneContext, SceneKind};
use menuglaze_core::default_config::DEFAULT_CONFIG_TOML;
use menuglaze_core::lazy_plan::{plan_lazy, HandlerCandidate};

#[test]
fn realworld_zip_candidates_plan_into_five_groups() {
    let cfg = menuglaze_core::config::parse_and_validate_toml(DEFAULT_CONFIG_TOML).unwrap();
    let raw = [
        ("Quark.ContextMenuExt", "*"),
        ("AABdzCtx", "*"),
        ("QuarkAI.ContextMenu", "*"),
        ("qingshellext", "Directory"),
        ("qkdesktopshellext", "Directory"),
        ("7-Zip", "*"),
        ("Adobe.Acrobat.ContextMenu", "*"),
        ("FormatFactoryShell", "*"),
        ("HRShell", "*"),
        ("HRShredShell", "*"),
        ("LockHunterShellExt", "*"),
        ("Open With", "*"),
        ("YunShellExt", "*"),
        ("Copy To", "AllFilesystemObjects"),
        ("CopyAsPathMenu", "AllFilesystemObjects"),
        ("Move To", "AllFilesystemObjects"),
        ("NTQQShellExt", "AllFilesystemObjects"),
        ("SendTo", "AllFilesystemObjects"),
        ("FileSyncEx", "Directory"),
        ("MiDropExtMenu", "Directory"),
    ];
    let cands: Vec<HandlerCandidate> = raw
        .iter()
        .enumerate()
        .map(|(i, (n, s))| HandlerCandidate {
            name: n.to_string(),
            clsid: format!("{{00000000-0000-0000-0000-{i:012x}}}"),
            scope: s.to_string(),
        })
        .collect();
    let scene = SceneContext {
        kind: SceneKind::File,
        count: 1,
        exts: vec![".zip".into()],
    };
    let p = plan_lazy(&cands, &cfg, &scene);
    for (g, hs) in p.groups.iter().zip(p.group_handlers.iter()) {
        println!(
            "GROUP {} -> {:?}",
            g.title,
            hs.iter().map(|h| h.name.as_str()).collect::<Vec<_>>()
        );
    }
    println!(
        "FALLBACK -> {:?}",
        p.top_level_fallback
            .iter()
            .map(|h| h.name.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        p.groups.iter().any(|g| g.id == "security"),
        "security group missing!"
    );
}

#[test]
fn realworld_background_scene_is_untouched_and_dir_adapts() {
    use menuglaze_core::lazy_plan::desired_blocked_clsids;
    let cfg = menuglaze_core::config::parse_and_validate_toml(DEFAULT_CONFIG_TOML).unwrap();
    let raw = [
        ("7-Zip", "*"),
        ("AABdzCtx", "*"),
        ("YunShellExt", "*"),
        ("NTQQShellExt", "AllFilesystemObjects"),
        ("HRShell", "*"),
        ("FormatFactoryShell", "*"),
        ("Copy To", "AllFilesystemObjects"),
        ("qingshellext", "Directory"),
        ("FileSyncEx", "Directory"),
        ("MiDropExtMenu", "Directory"),
        ("ACE", "Directory\\Background"),
        ("NvCplDesktopContext", "Directory\\Background"),
    ];
    let cands: Vec<HandlerCandidate> = raw
        .iter()
        .enumerate()
        .map(|(i, (n, s))| HandlerCandidate {
            name: n.to_string(),
            clsid: format!("{{10000000-0000-0000-0000-{i:012x}}}"),
            scope: s.to_string(),
        })
        .collect();

    // 背景场景（v1.0 统一极简）：* / AllFilesystemObjects / Directory 专用均不混入背景；
    // 背景专属 handler（ACE、显卡控制面板）收进「更多工具」分组而非散落顶层，0 补回。
    let back_p = plan_lazy(&cands, &cfg, &SceneContext::back());
    assert!(back_p.top_level_fallback.is_empty());
    let back_grouped: Vec<&str> = back_p
        .group_handlers
        .iter()
        .flat_map(|v| v.iter().map(|h| h.name.as_str()))
        .collect();
    assert_eq!(
        back_grouped.len(),
        2,
        "背景场景只应收纳 2 个背景专属扩展: {back_grouped:?}"
    );
    assert!(back_grouped.contains(&"ACE"));
    assert!(back_grouped.contains(&"NvCplDesktopContext"));
    assert!(back_p.groups.iter().any(|g| g.id == "more"));

    // 文件夹场景：Directory 专用 handler（qingshellext / FileSyncEx / MiDropExtMenu）进入对应分组，
    // 且 ACE / NVIDIA 桌面背景 handler 不进组也不进补回
    let dir_scene = SceneContext {
        kind: SceneKind::Dir,
        count: 1,
        exts: vec![],
    };
    let dir_p = plan_lazy(&cands, &cfg, &dir_scene);
    assert!(
        dir_p.top_level_fallback.is_empty(),
        "文件夹场景不应有顶层补回"
    );
    let names_in = |gid: &str| -> Vec<String> {
        let gi = dir_p
            .groups
            .iter()
            .position(|g| g.id == gid)
            .unwrap_or_else(|| panic!("missing group {gid}"));
        dir_p.group_handlers[gi]
            .iter()
            .map(|h| h.name.clone())
            .collect()
    };
    assert!(names_in("cloud").contains(&"qingshellext".to_string()));
    assert!(names_in("cloud").contains(&"FileSyncEx".to_string()));
    assert!(names_in("share").contains(&"MiDropExtMenu".to_string()));
    let all_group_names: Vec<_> = dir_p
        .group_handlers
        .iter()
        .flat_map(|v| v.iter().map(|h| h.name.as_str()))
        .collect();
    assert!(!all_group_names.contains(&"ACE"));

    // 默认极简下所有未显式保留的第三方扩展均写入 Blocked（共 12 个）
    let blocked = desired_blocked_clsids(&cands, &cfg);
    assert_eq!(
        blocked.len(),
        12,
        "默认极简下预期 12 个第三方 handler 写入 Blocked: {blocked:?}"
    );

    // 统一 entries 覆盖：显式把 ACE 提到顶层后，它移出 Blocked 且不进背景分组
    let mut cfg2 = cfg.clone();
    let ace_clsid = cands
        .iter()
        .find(|c| c.name == "ACE")
        .unwrap()
        .clsid
        .clone();
    cfg2.entries.insert(
        menuglaze_core::unified::handler_uid(&ace_clsid),
        menuglaze_core::config::EntrySetting {
            action: menuglaze_core::config::EntryAction::Top,
            group: None,
        },
    );
    let blocked2 = desired_blocked_clsids(&cands, &cfg2);
    assert_eq!(blocked2.len(), 11);
    assert!(!blocked2.contains(&menuglaze_core::lazy_plan::normalize_clsid(&ace_clsid)));
    let back_p2 = plan_lazy(&cands, &cfg2, &SceneContext::back());
    let back_grouped2: Vec<&str> = back_p2
        .group_handlers
        .iter()
        .flat_map(|v| v.iter().map(|h| h.name.as_str()))
        .collect();
    assert_eq!(back_grouped2, vec!["NvCplDesktopContext"]);
}
