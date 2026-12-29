//! v0.2 懒加载模式纯规划模块（零 Win32 依赖，跨平台可测）。
//!
//! 核心不变量：
//! 1. 凡是被 HKCU `Blocked` 跳过的第三方 handler，在当前场景下要么进入懒加载分组，
//!    要么（因场景条件不匹配而未归入分组时）进入 `top_level_fallback` 由引擎同步插回顶层，
//!    绝不发生「首屏跳过 + 分组不收 = 凭空消失」。唯一例外是显式 `action = "block"` 命中当前场景。
//! 2. 分组只在有匹配 handler 或有存活子孙分组时存活；存活祖先自底向上保留嵌套关系。
//! 3. 同一 CLSID 在一次菜单中只处理一次，规则「先命中先赢」。

use crate::config::{
    normalize_ext, Config, ExtMatch, GroupConfig, HandlerAction, HandlerRuleConfig, Position,
    SelMode,
};
use crate::context::{SceneContext, SceneKind};
use crate::matcher::{any_pattern_matches, split_patterns};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerCandidate {
    /// ContextMenuHandlers 注册子键名（如 "7-Zip"、"AABdzCtx"）。
    pub name: String,
    /// 注册表默认值解析出的 CLSID 字符串（形如 "{XXXX-...}"）。
    pub clsid: String,
    /// 所属注册范围（"*"、"Directory"、"Directory\\Background"、"Drive" 等）。
    pub scope: String,
}

impl HandlerCandidate {
    fn matches_patterns(&self, patterns: &[String]) -> bool {
        if patterns.is_empty() {
            return false;
        }
        any_pattern_matches(patterns, &self.name.to_lowercase())
            || any_pattern_matches(patterns, &self.clsid.to_lowercase())
    }
}

struct CompiledHandlerRule {
    patterns: Vec<String>,
    action: HandlerAction,
    group_idx: usize,
    types: Vec<SceneKind>,
    exts: Vec<String>,
    ext_match: ExtMatch,
    mode: SelMode,
}

impl CompiledHandlerRule {
    fn from_config(r: &HandlerRuleConfig, group_idx: usize) -> Self {
        Self {
            patterns: split_patterns(&r.match_expr),
            action: r.action,
            group_idx,
            types: r
                .types
                .iter()
                .filter_map(|t| SceneKind::from_str_key(t))
                .collect(),
            exts: r.exts.iter().map(|e| normalize_ext(e)).collect(),
            ext_match: r.ext_match,
            mode: r.mode,
        }
    }

    fn matches_scene(&self, scene: &SceneContext) -> bool {
        if !self.types.is_empty() && !self.types.contains(&scene.kind) {
            return false;
        }
        if !scene.matches_mode(self.mode) {
            return false;
        }
        if !scene.matches_exts(&self.exts, self.ext_match) {
            return false;
        }
        true
    }

    fn matches(&self, c: &HandlerCandidate, scene: &SceneContext) -> bool {
        c.matches_patterns(&self.patterns) && self.matches_scene(scene)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyPlanGroup {
    pub id: String,
    pub title: String,
    pub icon: Option<String>,
    pub position: Position,
    /// 父分组在输出 `groups` 中的索引（顶层为 None）。
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyPlan {
    /// 存活的嵌套分组（按原声明顺序排列，parent 已重映射）。
    pub groups: Vec<LazyPlanGroup>,
    /// 与 `groups` 一一对应：该分组子菜单内需要懒加载的第三方 handler。
    pub group_handlers: Vec<Vec<HandlerCandidate>>,
    /// 被 Blocked 但当前场景未收入任何分组、也未要求隐藏的项：需同步插回顶层。
    pub top_level_fallback: Vec<HandlerCandidate>,
}

fn group_by_id(groups: &[GroupConfig], id: &str) -> Option<usize> {
    groups.iter().position(|g| g.id == id)
}

/// 判断注册在某个 ContextMenuHandlers 作用域下的 handler 是否会在当前场景被资源管理器原生加载。
/// 不匹配当前场景的作用域项既不收入分组也不放进顶层补回（因为原生本来就不会在此场景显示它）。
pub fn candidate_applies_to_scene(scope: &str, kind: SceneKind) -> bool {
    let s = scope.trim().to_ascii_lowercase().replace('/', "\\");
    match s.as_str() {
        "*" | "allfilesystemobjects" => kind != SceneKind::Back,
        "directory" | "folder" => kind == SceneKind::Dir,
        "directory\\background" => kind == SceneKind::Back,
        "drive" => kind == SceneKind::Drive,
        _ => true,
    }
}

/// 计算当前场景下的懒加载菜单结构。
pub fn plan_lazy(candidates: &[HandlerCandidate], cfg: &Config, scene: &SceneContext) -> LazyPlan {
    let g = cfg.groups.len();
    let compiled: Vec<CompiledHandlerRule> = cfg
        .handlers
        .iter()
        .map(|r| {
            let gi = r
                .group
                .as_deref()
                .and_then(|gid| group_by_id(&cfg.groups, gid))
                .unwrap_or(0);
            CompiledHandlerRule::from_config(r, gi)
        })
        .collect();

    let mut buckets: Vec<Vec<HandlerCandidate>> = vec![Vec::new(); g];
    let mut fallback: Vec<HandlerCandidate> = Vec::new();
    let mut seen_clsids: HashSet<String> = HashSet::new();

    for c in candidates {
        if c.clsid.trim().is_empty() || !candidate_applies_to_scene(&c.scope, scene.kind) {
            continue;
        }
        let norm_clsid = normalize_clsid(&c.clsid);
        if !seen_clsids.insert(norm_clsid.clone()) {
            continue;
        }

        // v1.0：显式 entries 中的 handler:{CLSID} 设置优先于一切场景规则
        if let Some(es) = crate::unified::handler_explicit_setting(cfg, &c.clsid) {
            match es.action {
                crate::config::EntryAction::Top => continue, // 原生顶层，不写 Blocked
                crate::config::EntryAction::Hide => continue, // 已 Blocked，隐藏不进组
                crate::config::EntryAction::Group => {
                    if let Some(gid) = es.group.as_deref() {
                        if let Some(gi) = group_by_id(&cfg.groups, gid) {
                            buckets[gi].push(c.clone());
                        }
                    }
                }
            }
            continue;
        }

        let rule_by_name: Option<&CompiledHandlerRule> =
            compiled.iter().find(|r| c.matches_patterns(&r.patterns));
        let scene_rule: Option<&CompiledHandlerRule> =
            compiled.iter().find(|r| r.matches(c, scene));

        // 默认极简：未命中任何 handler 规则的第三方扩展统一进自动分类/更多分组（其全局 Blocked 已跳过）
        if scene_rule.is_none() && rule_by_name.is_none() && cfg.minimal.enabled {
            if let Some(gid) = crate::unified::default_handler_group(cfg, &c.name) {
                if let Some(gi) = group_by_id(&cfg.groups, &gid) {
                    buckets[gi].push(c.clone());
                    continue;
                }
            }
        }

        if let Some(r) = scene_rule {
            if r.action == HandlerAction::Group
                && !buckets[r.group_idx]
                    .iter()
                    .any(|x| normalize_clsid(&x.clsid) == norm_clsid)
            {
                buckets[r.group_idx].push(c.clone());
            }
            // Block：命中显式隐藏，不进分组也不进 fallback（Shift 模式全量加载）
            // Keep：不在 desired_blocked_clsids 中，Explorer 已原生同步加载，无需处理
            continue;
        }

        // 当前场景无规则命中：若该 handler 的 CLSID 会被我们写进全局 Blocked，则必须同步补回顶层防丢失。
        let would_block = rule_by_name
            .is_some_and(|r| matches!(r.action, HandlerAction::Group | HandlerAction::Block));
        if would_block {
            fallback.push(c.clone());
        }
    }

    // 自底向上标记存活分组：有直接 handler 的分组存活；存活分组的所有祖先均存活。
    let mut alive = vec![false; g];
    for gi in 0..g {
        if !buckets[gi].is_empty() {
            alive[gi] = true;
            let mut p = cfg.groups[gi].parent.as_deref();
            let mut steps = 0;
            while let Some(pid) = p {
                if steps >= g {
                    break;
                }
                steps += 1;
                if let Some(pi) = group_by_id(&cfg.groups, pid) {
                    alive[pi] = true;
                    p = cfg.groups[pi].parent.as_deref();
                } else {
                    break;
                }
            }
        }
    }

    let mut old_to_new = vec![usize::MAX; g];
    let mut out_groups = Vec::new();
    let mut out_handlers = Vec::new();
    for gi in 0..g {
        if alive[gi] {
            old_to_new[gi] = out_groups.len();
            out_groups.push(LazyPlanGroup {
                id: cfg.groups[gi].id.clone(),
                title: cfg.groups[gi].title.clone(),
                icon: cfg.groups[gi].icon.clone(),
                position: cfg.groups[gi].position,
                parent: None,
            });
            out_handlers.push(std::mem::take(&mut buckets[gi]));
        }
    }
    for gi in 0..g {
        if alive[gi] {
            let ni = old_to_new[gi];
            out_groups[ni].parent = cfg.groups[gi]
                .parent
                .as_deref()
                .and_then(|pid| group_by_id(&cfg.groups, pid))
                .map(|old_pi| old_to_new[old_pi])
                .filter(|&x| x != usize::MAX);
        }
    }

    LazyPlan {
        groups: out_groups,
        group_handlers: out_handlers,
        top_level_fallback: fallback,
    }
}

pub fn normalize_clsid(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('{') {
        t.to_uppercase()
    } else {
        format!("{{{t}}}").to_uppercase()
    }
}

/// 计算 `cmenu sync/install` 应写入 HKCU `Shell Extensions\Blocked` 的 CLSID 集合（去重、大写规范）。
/// 只包含被规则 Group/Block 按名称/CLSID 命中的项，跳过 Keep 与 MenuGlaze 自身。
pub fn desired_blocked_clsids(candidates: &[HandlerCandidate], cfg: &Config) -> Vec<String> {
    if !cfg.general.enabled || !cfg.lazy.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for c in candidates {
        let clsid = normalize_clsid(&c.clsid);
        if clsid == crate::unified::MENU_GLAZE_CLSID || !seen.insert(clsid.clone()) {
            continue;
        }
        let (policy, _explicit) = crate::unified::handler_block_policy(&c.name, &c.clsid, cfg);
        if matches!(policy, crate::unified::HandlerBlockPolicy::Blocked(_)) {
            out.push(clsid);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(name: &str) -> HandlerCandidate {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        HandlerCandidate {
            name: name.to_string(),
            clsid: format!("{{00000000-0000-0000-0000-{n:012x}}}"),
            scope: "*".into(),
        }
    }

    fn parse(text: &str) -> Config {
        crate::config::parse_and_validate_toml(text).unwrap()
    }

    #[test]
    fn keep_precedes_group_in_blocked_list() {
        let cfg = parse(
            r#"
            [[groups]]
            id = "compress"
            title = "压缩"
            [[handlers]]
            match = "Bandizip"
            action = "keep"
            [[handlers]]
            match = "*Bandizip*|7-Zip"
            group = "compress"
            "#,
        );
        let cs = vec![
            HandlerCandidate {
                clsid: "{AAAA0000-0000-0000-0000-000000000001}".into(),
                name: "7-Zip".into(),
                scope: "*".into(),
            },
            HandlerCandidate {
                clsid: "{BBBB0000-0000-0000-0000-000000000002}".into(),
                name: "Bandizip".into(),
                scope: "*".into(),
            },
        ];
        let blocked = desired_blocked_clsids(&cs, &cfg);
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0], "{AAAA0000-0000-0000-0000-000000000001}");
    }

    #[test]
    fn scene_mismatch_falls_back_to_top_level_instead_of_vanishing() {
        let cfg = parse(
            r#"
            [lazy]
            enabled = true
            [[groups]]
            id = "compress"
            title = "压缩"
            [[handlers]]
            match = "7-Zip"
            group = "compress"
            types = ["file"]
            [[handlers]]
            match = "NeverShow"
            action = "block"
            "#,
        );
        let c7z = cand("7-Zip");
        let cblock = cand("NeverShowTool");
        let cs = vec![c7z.clone(), cblock.clone()];

        // file 场景：7-Zip 进分组，NeverShow 隐藏
        let p1 = plan_lazy(&cs, &cfg, &SceneContext::file_single(".zip"));
        assert_eq!(p1.groups.len(), 1);
        assert_eq!(p1.group_handlers[0].len(), 1);
        assert!(p1.top_level_fallback.is_empty());

        // dir 场景：7-Zip 有 file 限制未进分组，但已被 Blocked，必须进 fallback 同步插回顶层
        let dir_scene = SceneContext {
            kind: SceneKind::Dir,
            count: 1,
            exts: vec![],
        };
        let p2 = plan_lazy(&cs, &cfg, &dir_scene);
        assert!(p2.groups.is_empty());
        assert_eq!(p2.top_level_fallback.len(), 1);
        assert_eq!(p2.top_level_fallback[0].name, "7-Zip");

        // NeverShow 带 types 时在非匹配场景同样进 fallback 而不丢失
        let cfg2 = parse(
            r#"
            [[handlers]]
            match = "NeverShow"
            action = "block"
            types = ["file"]
            "#,
        );
        let p3 = plan_lazy(&[cblock], &cfg2, &dir_scene);
        assert_eq!(p3.top_level_fallback.len(), 1);
    }

    #[test]
    fn directory_scope_handler_ignored_on_file_scene() {
        let cfg = parse(
            r#"
            [[groups]]
            id = "compress"
            title = "压缩"
            [[handlers]]
            match = "DirOnlyZip"
            group = "compress"
            "#,
        );
        let mut c = cand("DirOnlyZip");
        c.scope = "Directory".into();
        let file_p = plan_lazy(&[c.clone()], &cfg, &SceneContext::file_single(".zip"));
        assert!(file_p.groups.is_empty());
        assert!(
            file_p.top_level_fallback.is_empty(),
            "Directory 专用项不应在文件场景补回顶层"
        );

        let dir_scene = SceneContext {
            kind: SceneKind::Dir,
            count: 1,
            exts: vec![],
        };
        let dir_p = plan_lazy(&[c], &cfg, &dir_scene);
        assert_eq!(dir_p.groups.len(), 1);
        assert_eq!(dir_p.group_handlers[0].len(), 1);

        assert!(candidate_applies_to_scene("*", SceneKind::Drive));
        assert!(!candidate_applies_to_scene("*", SceneKind::Back));
        assert!(candidate_applies_to_scene(
            "Directory\\Background",
            SceneKind::Back
        ));
        assert!(!candidate_applies_to_scene(
            "Directory\\Background",
            SceneKind::Dir
        ));
        assert!(candidate_applies_to_scene("Drive", SceneKind::Drive));
    }

    #[test]
    fn default_config_parses_and_plans_zip_scene() {
        let cfg =
            crate::config::parse_and_validate_toml(crate::default_config::DEFAULT_CONFIG_TOML)
                .expect("默认配置应通过校验");
        assert!(cfg.groups.len() >= 5);
        assert!(cfg.groups.iter().all(|g| g.icon.is_some()));
    }

    #[test]
    fn nested_parent_group_survives_via_child_handlers() {
        let cfg = parse(
            r#"
            [[groups]]
            id = "parent"
            title = "父组"
            [[groups]]
            id = "child"
            title = "子组"
            parent = "parent"
            [[handlers]]
            match = "7-Zip"
            group = "child"
            "#,
        );
        let p = plan_lazy(&[cand("7-Zip")], &cfg, &SceneContext::file_single(".zip"));
        assert_eq!(p.groups.len(), 2);
        assert_eq!(p.groups[0].id, "parent");
        assert_eq!(p.groups[1].parent, Some(0));
        assert!(p.group_handlers[0].is_empty());
        assert_eq!(p.group_handlers[1].len(), 1);
    }
}
