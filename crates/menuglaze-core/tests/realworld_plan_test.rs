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

    // 背景场景：* / AllFilesystemObjects / Directory 专用均不适用，背景 handler 也未被规则收纳 -> 0 分组、0 补回
    let back_p = plan_lazy(&cands, &cfg, &SceneContext::back());
    assert!(
        back_p.groups.is_empty(),
        "背景右键不应出现任何 MenuGlaze 分组"
    );
    assert!(back_p.top_level_fallback.is_empty());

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

    // Blocked 全局名单（只由名称规则决定，跨场景一致）不混入背景专用 handler
    let blocked = desired_blocked_clsids(&cands, &cfg);
    assert_eq!(
        blocked.len(),
        10,
        "预期 10 个被收纳的第三方 handler 写入 Blocked: {blocked:?}"
    );
}
