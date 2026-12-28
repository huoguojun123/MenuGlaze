use menuglaze_core::config::parse_and_validate_toml;
use menuglaze_core::context::SceneContext;
use menuglaze_core::default_config::DEFAULT_CONFIG_TOML;
use menuglaze_core::planner::{plan_menu, CompiledConfig, MenuItemMeta, Placement};

fn items(list: &[&str]) -> Vec<MenuItemMeta> {
    list.iter()
        .enumerate()
        .map(|(i, t)| MenuItemMeta {
            source_pos: i,
            command_id: 1000 + i as u32,
            title: t.to_string(),
            is_separator: t.is_empty(),
            has_submenu: t.contains("7-Zip") || t.contains("打开方式"),
        })
        .collect()
}

fn config_from(toml_text: &str) -> CompiledConfig {
    let cfg = parse_and_validate_toml(toml_text).expect("valid config");
    CompiledConfig::new(&cfg)
}

/// 验证核心不变量：非隐藏项一个不少、不重复；隐藏项恰好是规则要求隐藏的。
fn assert_ids_preserved(items: &[MenuItemMeta], placements: &[Placement], expect_hide: &[u32]) {
    assert_eq!(items.len(), placements.len());
    let mut orig: Vec<u32> = items
        .iter()
        .filter(|i| !i.is_separator)
        .map(|i| i.command_id)
        .collect();
    orig.sort_unstable();
    orig.dedup();

    let mut kept: Vec<u32> = items
        .iter()
        .zip(placements.iter())
        .filter_map(|(item, p)| {
            if item.is_separator {
                return None;
            }
            match p {
                Placement::Keep | Placement::MoveTo(_) => Some(item.command_id),
                Placement::Hide => None,
            }
        })
        .collect();
    kept.sort_unstable();

    let mut expected = orig.clone();
    for h in expect_hide {
        expected.retain(|id| id != h);
    }
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(kept, expected, "保留项 command_id 多重集合必须精确匹配");
}

#[test]
fn default_config_parses_and_validates() {
    let cfg = parse_and_validate_toml(DEFAULT_CONFIG_TOML).unwrap();
    assert!(cfg.general.enabled && cfg.general.bypass_on_shift);
    assert!(cfg.groups.len() >= 2);
}

#[test]
fn shift_bypass_keeps_everything_untouched() {
    let cc = config_from(DEFAULT_CONFIG_TOML);
    let src = items(&["7-Zip 解压", "百度网盘", "打开方式", "属性"]);
    let scene = SceneContext::file_single(".zip");
    let plan = plan_menu(&src, &cc, &scene, true);
    assert!(plan.groups.is_empty());
    assert!(plan.placements.iter().all(|p| *p == Placement::Keep));
}

#[test]
fn groups_only_appear_when_non_empty_and_nest_correctly() {
    let cc = config_from(
        r#"
[[groups]]
id = "a"
title = "A组"
[[groups]]
id = "a_child"
title = "A的子组"
parent = "a"
[[groups]]
id = "empty_group"
title = "空分组"
position = "bottom"

[[rules]]
match = "Foo"
group = "a_child"
[[rules]]
match = "Bar"
group = "empty_group"
types = ["file"]
"#,
    );

    // 背景场景下 Bar 规则因 types 不命中，empty_group 也不存活
    let scene = SceneContext::back();
    let src = items(&["Foo工具", "Bar工具", "原生属性"]);
    let plan = plan_menu(&src, &cc, &scene, false);
    assert_eq!(plan.groups.len(), 2, "只保留 a 与 a_child，空分组被裁剪");
    assert_eq!(plan.groups[0].id, "a");
    assert_eq!(plan.groups[1].id, "a_child");
    assert_eq!(plan.groups[1].parent, Some(0));
    assert_eq!(plan.placements[0], Placement::MoveTo(1));
    assert_eq!(
        plan.placements[1],
        Placement::Keep,
        "不匹配 types 的项原位保留"
    );
    assert_eq!(plan.placements[2], Placement::Keep);

    assert_ids_preserved(&src, &plan.placements, &[]);

    let group_items = plan.group_items(&plan.placements);
    assert_eq!(group_items[1], vec![0], "Foo工具 进入 a_child");
}

#[test]
fn parent_order_in_toml_does_not_matter() {
    // 子分组定义在父分组之前时，parent 索引也必须正确解析
    let cc = config_from(
        r#"
[[groups]]
id = "child"
title = "子"
parent = "parent"
[[groups]]
id = "parent"
title = "父"

[[rules]]
match = "X"
group = "child"
"#,
    );
    let src = items(&["X 工具"]);
    let plan = plan_menu(&src, &cc, &SceneContext::back(), false);
    assert_eq!(plan.groups.len(), 2);
    let child_pos = plan.groups.iter().position(|g| g.id == "child").unwrap();
    let parent_pos = plan.groups.iter().position(|g| g.id == "parent").unwrap();
    assert_eq!(plan.groups[child_pos].parent, Some(parent_pos));
    assert_eq!(plan.placements[0], Placement::MoveTo(child_pos));
}

#[test]
fn first_matching_rule_wins_and_hide_preserves_rest() {
    let cc = config_from(
        r#"
[[groups]]
id = "g1"
title = "一组"

[[rules]]
match = "网盘"
group = "g1"
[[rules]]
match = "百度*"
action = "hide"
"#,
    );
    let src = items(&["百度网盘同步", "百度网盘隐藏测试", "普通项"]);
    let scene = SceneContext::file_single(".txt");
    // 注意：第一条命中“云盘”的规则优先，所以前两项都 MoveTo(0)，第三条 Keep，无 Hide
    let plan = plan_menu(&src, &cc, &scene, false);
    assert_eq!(plan.placements[0], Placement::MoveTo(0));
    assert_eq!(plan.placements[1], Placement::MoveTo(0));
    assert_eq!(plan.placements[2], Placement::Keep);
    assert_ids_preserved(&src, &plan.placements, &[]);

    // 反转顺序后 hide 优先生效
    let cc2 = config_from(
        r#"
[[groups]]
id = "g1"
title = "一组"

[[rules]]
match = "测试"
action = "hide"
[[rules]]
match = "网盘"
group = "g1"
"#,
    );
    let plan2 = plan_menu(&src, &cc2, &scene, false);
    assert_eq!(plan2.placements[0], Placement::MoveTo(0));
    assert_eq!(plan2.placements[1], Placement::Hide);
    assert_ids_preserved(&src, &plan2.placements, &[src[1].command_id]);
}

#[test]
fn extension_and_mode_conditions_filter_correctly() {
    let cc = config_from(
        r#"
[[groups]]
id = "zip_grp"
title = "压缩包"

[[rules]]
match = "*"
group = "zip_grp"
types = ["file"]
exts = ["zip", ".7z"]
mode = "single"
"#,
    );
    let src = items(&["工具A", "工具B"]);
    // 单选 .zip：两个非分隔项都进组（match="*"）
    let p1 = plan_menu(&src, &cc, &SceneContext::file_single(".zip"), false);
    assert_eq!(
        p1.placements,
        vec![Placement::MoveTo(0), Placement::MoveTo(0)]
    );
    assert_ids_preserved(&src, &p1.placements, &[]);

    // 多选 .zip：mode=single 不满足 → 保留原位
    let multi = SceneContext {
        kind: menuglaze_core::SceneKind::File,
        count: 2,
        exts: vec![".zip".into()],
    };
    let p2 = plan_menu(&src, &cc, &multi, false);
    assert_eq!(p2.placements, vec![Placement::Keep, Placement::Keep]);
    assert!(p2.groups.is_empty());

    // .txt：扩展名不满足 → 保留原位
    let p3 = plan_menu(&src, &cc, &SceneContext::file_single(".txt"), false);
    assert_eq!(p3.placements, vec![Placement::Keep, Placement::Keep]);
}

#[test]
fn global_enabled_false_disables_all() {
    let cc = config_from(
        r#"
[general]
enabled = false
[[groups]]
id = "g"
title = "G"
[[rules]]
match = "*"
group = "g"
"#,
    );
    let src = items(&["A", "B"]);
    let plan = plan_menu(&src, &cc, &SceneContext::back(), false);
    assert_eq!(plan.placements, vec![Placement::Keep, Placement::Keep]);
    assert!(plan.groups.is_empty());
}

#[test]
fn invalid_configs_produce_clear_errors() {
    // 重复 id + 不存在的 group + hide 带 group + 空 match
    let bad = r#"
[[groups]]
id = "dup"
title = "A"
[[groups]]
id = "dup"
title = "B"
parent = "missing"

[[rules]]
match = "   "
group = "nowhere"
action = "move"

[[rules]]
match = "ok"
group = "dup"
action = "hide"
"#;
    let err = parse_and_validate_toml(bad).unwrap_err();
    let joined = err.to_string();
    assert!(joined.contains("重复定义"));
    assert!(joined.contains("missing"));
    assert!(joined.contains("nowhere"));
    assert!(joined.contains("hide"));

    // 自引用循环
    let cyc = r#"
[[groups]]
id = "self_loop"
title = "自环"
parent = "self_loop"
"#;
    assert!(parse_and_validate_toml(cyc).is_err());

    // 间接循环 a -> b -> a
    let cyc2 = r#"
[[groups]]
id = "a"
title = "a"
parent = "b"
[[groups]]
id = "b"
title = "b"
parent = "a"
"#;
    assert!(parse_and_validate_toml(cyc2).is_err());

    // 拼错的字段名会被 deny_unknown_fields 拦截
    let typo = r#"
[[groups]]
id = "g"
title = "G"
titel = "拼错"
"#;
    assert!(parse_and_validate_toml(typo).is_err());
}

#[test]
fn fuzz_random_item_sets_never_lose_non_hidden_ids() {
    // 确定性伪随机测试（无需外部 rand crate）
    let cc = config_from(
        r#"
[[groups]]
id = "g1"
title = "G1"
[[groups]]
id = "g2"
title = "G2"
parent = "g1"
[[groups]]
id = "g3"
title = "G3"
position = "bottom"
[[rules]]
match = "a*"
group = "g2"
[[rules]]
match = "*b*"
group = "g3"
[[rules]]
match = "*c*"
action = "hide"
"#,
    );
    let alphabet = ["abc", "ab", "bc", "cd", "xyz", "", "a*b", "a&c"];
    let mut seed: u64 = 0xDEAD_BEEF;
    for _ in 0..500 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let len = (seed % 30) as usize;
        let mut raw = Vec::new();
        for i in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let s = alphabet[(seed as usize) % alphabet.len()];
            let mut it = items(&[s]);
            it[0].source_pos = i;
            it[0].command_id = 500 + i as u32;
            raw.push(it[0].clone());
        }
        let scene = SceneContext::file_single(".zip");
        let plan = plan_menu(&raw, &cc, &scene, false);
        // 仅允许第一条 hide 规则（含 c 且不含 a* 且不含 b）隐藏
        let expected_hidden: Vec<u32> = raw
            .iter()
            .filter(|it| {
                let t = it.title.to_lowercase();
                let m1 = t.starts_with('a');
                let m2 = t.contains('b');
                let m3 = t.contains('c');
                !it.is_separator && !m1 && !m2 && m3
            })
            .map(|it| it.command_id)
            .collect();
        assert_ids_preserved(&raw, &plan.placements, &expected_hidden);
        // 所有 placement 的分组索引都必须有效
        for p in &plan.placements {
            if let Placement::MoveTo(g) = p {
                assert!(*g < plan.groups.len());
            }
        }
        // parent 索引必须指向合法下标且严格小于自身（拓扑或数组顺序下均有效映射）并排除自环
        for (idx, g) in plan.groups.iter().enumerate() {
            if let Some(p) = g.parent {
                assert!(p < plan.groups.len() && p != idx);
            }
        }
    }
}
