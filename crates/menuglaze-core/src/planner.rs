use crate::config::{Config, ExtMatch, GroupConfig, Position, RuleAction, RuleConfig, SelMode};
use crate::context::{SceneContext, SceneKind};
use crate::matcher::{any_pattern_matches, split_patterns};
use std::collections::HashMap;

/// 原始菜单项的轻量快照（与 Win32 解耦）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItemMeta {
    pub source_pos: usize,
    pub command_id: u32,
    pub title: String,
    pub is_separator: bool,
    pub has_submenu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedGroup {
    pub id: String,
    pub title: String,
    pub position: Position,
    /// 在 `MenuPlan.groups` 中的父分组索引（无父分组则为 None）。
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Keep,
    MoveTo(usize),
    Hide,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuPlan {
    /// 仅包含存活的顶层/子分组（已裁剪空分组）。
    pub groups: Vec<PlannedGroup>,
    /// 与输入 `&[MenuItemMeta]` 一一对应的放置决策。
    pub placements: Vec<Placement>,
}

impl MenuPlan {
    pub fn group_items(&self, placements: &[Placement]) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); self.groups.len()];
        for (i, p) in placements.iter().enumerate() {
            if let Placement::MoveTo(g) = p {
                out[*g].push(i);
            }
        }
        out
    }
}

struct CompiledRule {
    patterns: Vec<String>,
    action: RuleAction,
    group_idx: usize,
    types: Vec<SceneKind>,
    exts: Vec<String>,
    ext_match: ExtMatch,
    mode: SelMode,
}

impl CompiledRule {
    fn from_config(r: &RuleConfig, group_idx: usize) -> Self {
        Self {
            patterns: split_patterns(&r.match_expr),
            action: r.action,
            group_idx,
            types: r
                .types
                .iter()
                .filter_map(|t| SceneKind::from_str_key(t))
                .collect(),
            exts: r
                .exts
                .iter()
                .map(|e| crate::config::normalize_ext(e))
                .collect(),
            ext_match: r.ext_match,
            mode: r.mode,
        }
    }

    fn matches(&self, title_lc: &str, scene: &SceneContext) -> bool {
        if !self.patterns.is_empty() && !any_pattern_matches(&self.patterns, title_lc) {
            return false;
        }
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
}

pub struct CompiledConfig {
    groups: Vec<GroupConfig>,
    parent_indices: Vec<Option<usize>>,
    rules: Vec<CompiledRule>,
    pub enabled: bool,
    pub bypass_on_shift: bool,
}

impl CompiledConfig {
    /// 调用前需确保 `cfg.validate()` 已通过。
    pub fn new(cfg: &Config) -> Self {
        let id_to_idx: HashMap<&str, usize> = cfg
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.as_str(), i))
            .collect();

        let parent_indices = cfg
            .groups
            .iter()
            .map(|g| {
                g.parent
                    .as_deref()
                    .and_then(|pid| id_to_idx.get(pid).copied())
            })
            .collect();

        let rules = cfg
            .rules
            .iter()
            .map(|r| {
                let g_idx = r
                    .group
                    .as_deref()
                    .and_then(|gid| id_to_idx.get(gid).copied())
                    .unwrap_or(usize::MAX);
                CompiledRule::from_config(r, g_idx)
            })
            .collect();

        Self {
            groups: cfg.groups.clone(),
            parent_indices,
            rules,
            enabled: cfg.general.enabled,
            bypass_on_shift: cfg.general.bypass_on_shift,
        }
    }
}

enum Decision {
    Keep,
    Hide,
    Move(usize),
}

pub fn plan_menu(
    items: &[MenuItemMeta],
    cfg: &CompiledConfig,
    scene: &SceneContext,
    shift_down: bool,
) -> MenuPlan {
    let bypass = !cfg.enabled || (shift_down && cfg.bypass_on_shift);
    if bypass {
        return MenuPlan {
            groups: Vec::new(),
            placements: vec![Placement::Keep; items.len()],
        };
    }

    let mut decisions = Vec::with_capacity(items.len());
    for item in items {
        if item.is_separator {
            decisions.push(Decision::Keep);
            continue;
        }
        let title_lc = item.title.to_lowercase();
        let mut chosen = Decision::Keep;
        for r in &cfg.rules {
            // 防御编译后异常索引
            if r.action == RuleAction::Move && r.group_idx == usize::MAX {
                continue;
            }
            if r.matches(&title_lc, scene) {
                chosen = match r.action {
                    RuleAction::Hide => Decision::Hide,
                    RuleAction::Move => Decision::Move(r.group_idx),
                };
                break; // 先命中先赢
            }
        }
        decisions.push(chosen);
    }

    // 标记存活分组（任何有直接移入项的分组及其祖先链均存活）
    let n_groups = cfg.groups.len();
    let mut live = vec![false; n_groups];
    for d in &decisions {
        if let Decision::Move(g) = d {
            let mut cur = Some(*g);
            while let Some(idx) = cur {
                if live[idx] {
                    break; // 已标记过，祖先链之前已传播
                }
                live[idx] = true;
                cur = cfg.parent_indices[idx];
            }
        }
    }

    let mut old_to_new = vec![usize::MAX; n_groups];
    let mut planned_groups: Vec<PlannedGroup> = Vec::new();
    for (old_idx, g) in cfg.groups.iter().enumerate() {
        if live[old_idx] {
            let new_idx = planned_groups.len();
            old_to_new[old_idx] = new_idx;
            planned_groups.push(PlannedGroup {
                id: g.id.clone(),
                title: g.title.clone(),
                position: g.position,
                parent: cfg.parent_indices[old_idx].map(|p| old_to_new[p]),
            });
        }
    }

    // 第二遍统一重算 parent 索引，与 groups 在 TOML 中的声明顺序无关
    for (old_idx, _) in cfg.groups.iter().enumerate() {
        if live[old_idx] {
            let new_idx = old_to_new[old_idx];
            planned_groups[new_idx].parent = cfg.parent_indices[old_idx]
                .map(|p| old_to_new[p])
                .filter(|i| *i != usize::MAX);
        }
    }

    let placements = decisions
        .into_iter()
        .map(|d| match d {
            Decision::Keep => Placement::Keep,
            Decision::Hide => Placement::Hide,
            Decision::Move(g) if live[g] && old_to_new[g] != usize::MAX => {
                Placement::MoveTo(old_to_new[g])
            }
            Decision::Move(_) => Placement::Keep,
        })
        .collect();

    MenuPlan {
        groups: planned_groups,
        placements,
    }
}
