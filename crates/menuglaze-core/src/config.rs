use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct Config {
    pub general: GeneralConfig,
    pub lazy: LazyConfig,
    pub groups: Vec<GroupConfig>,
    pub rules: Vec<RuleConfig>,
    pub handlers: Vec<HandlerRuleConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralConfig {
    pub enabled: bool,
    pub bypass_on_shift: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bypass_on_shift: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LazyConfig {
    /// v0.2 主模式开关：true 时启用懒加载分组模式；false 时完全透传原生菜单（不建分组、不干预）。
    pub enabled: bool,
}

impl Default for LazyConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum Position {
    Top,
    #[default]
    AfterOpen,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupConfig {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub position: Position,
    /// 可选图标：内置名（"archive" / "cloud" / "folder" / "link" / "tools" 等，或 "stock:N"）、
    /// 或外部图标路径（"C:\\icon.ico" / "C:\\app.exe,0"）。
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum HandlerAction {
    /// 收纳进指定分组：加入 HKCU Blocked（首屏跳过加载），悬停展开分组时才懒加载执行。
    #[default]
    Group,
    /// 保持原生同步加载（若前面规则命中 Keep 则优先于后面的 Group/Block）。
    Keep,
    /// 彻底从日常菜单隐藏（加入 HKCU Blocked，不进懒加载分组；Shift 全量模式仍可见）。
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HandlerRuleConfig {
    /// 匹配 ContextMenuHandlers 注册子键名（如 "7-Zip"、"AABdzCtx"、"YunShellExt"）或 CLSID 字符串。
    #[serde(rename = "match")]
    pub match_expr: String,
    pub action: HandlerAction,
    pub group: Option<String>,
    pub types: Vec<String>,
    pub exts: Vec<String>,
    pub ext_match: ExtMatch,
    pub mode: SelMode,
}

impl Default for HandlerRuleConfig {
    fn default() -> Self {
        Self {
            match_expr: String::new(),
            action: HandlerAction::Group,
            group: None,
            types: Vec::new(),
            exts: Vec::new(),
            ext_match: ExtMatch::Any,
            mode: SelMode::Any,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum RuleAction {
    #[default]
    Move,
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum SelMode {
    #[default]
    Any,
    Single,
    Multiple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ExtMatch {
    #[default]
    Any,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleConfig {
    #[serde(rename = "match")]
    pub match_expr: String,
    pub action: RuleAction,
    pub group: Option<String>,
    pub types: Vec<String>,
    pub exts: Vec<String>,
    pub ext_match: ExtMatch,
    pub mode: SelMode,
}

impl Default for RuleConfig {
    fn default() -> Self {
        Self {
            match_expr: String::new(),
            action: RuleAction::Move,
            group: None,
            types: Vec::new(),
            exts: Vec::new(),
            ext_match: ExtMatch::Any,
            mode: SelMode::Any,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub errors: Vec<String>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "配置校验未通过（共 {} 个问题）：", self.errors.len())?;
        for (i, e) in self.errors.iter().enumerate() {
            write!(f, "\n  {}. {}", i + 1, e)?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

pub fn normalize_ext(raw: &str) -> String {
    let trimmed = raw.trim().to_lowercase();
    if trimmed.is_empty() {
        return trimmed;
    }
    if trimmed.starts_with('.') {
        trimmed
    } else {
        format!(".{trimmed}")
    }
}

/// 解析并校验 TOML 配置文本，返回完整的中文错误列表。
pub fn parse_and_validate_toml(text: &str) -> Result<Config, ConfigError> {
    let cfg: Config = match toml::from_str(text) {
        Ok(c) => c,
        Err(e) => {
            return Err(ConfigError {
                errors: vec![format!("TOML 语法错误：{e}")],
            })
        }
    };
    cfg.validate()?;
    Ok(cfg)
}

impl Config {
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut errors = Vec::new();
        let mut id_to_idx: HashMap<&str, usize> = HashMap::new();

        for (i, g) in self.groups.iter().enumerate() {
            if g.id.trim().is_empty() {
                errors.push(format!(
                    "第 {} 个分组（groups[{}]）的 id 不能为空",
                    i + 1,
                    i
                ));
            }
            if g.title.trim().is_empty() {
                errors.push(format!("分组 `{}` 的 title 不能为空", g.id));
            }
            if id_to_idx.insert(g.id.as_str(), i).is_some() {
                errors.push(format!("分组 id `{}` 重复定义", g.id));
            }
        }

        // 父分组引用检查
        for g in &self.groups {
            if let Some(p) = &g.parent {
                if p == &g.id {
                    errors.push(format!("分组 `{}` 的 parent 不能指向自己", g.id));
                } else if !id_to_idx.contains_key(p.as_str()) {
                    errors.push(format!("分组 `{}` 的 parent `{}` 不存在", g.id, p));
                }
            }
        }

        // 循环引用检测：沿 parent 链最多走 N 步，超过 N 步即存在环
        let n = self.groups.len();
        for g in &self.groups {
            let mut cur = g.parent.as_deref();
            let mut steps = 0usize;
            while let Some(cid) = cur {
                if steps >= n {
                    errors.push(format!("分组 `{}` 的 parent 链存在循环引用", g.id));
                    break;
                }
                steps += 1;
                cur = id_to_idx
                    .get(cid)
                    .and_then(|&idx| self.groups[idx].parent.as_deref());
            }
        }

        let valid_types = ["file", "dir", "back", "drive"];
        for (i, r) in self.rules.iter().enumerate() {
            let label = format!("第 {} 条规则（match='{}'）", i + 1, r.match_expr);
            if r.match_expr.split('|').all(|s| s.trim().is_empty()) {
                errors.push(format!(
                    "{label} 的 match 不能为空（空表达式可能误匹配全部菜单）"
                ));
            }
            match r.action {
                RuleAction::Move => match &r.group {
                    None => errors.push(format!("{label} 为 action='move'，必须指定 group 字段")),
                    Some(gid) if !id_to_idx.contains_key(gid.as_str()) => {
                        errors.push(format!("{label} 引用的目标分组 `{gid}` 不存在"));
                    }
                    _ => {}
                },
                RuleAction::Hide => {
                    if r.group.is_some() {
                        errors.push(format!("{label} 为 action='hide'，不应设置 group 字段"));
                    }
                }
            }
            for t in &r.types {
                if !valid_types.contains(&t.as_str()) {
                    errors.push(format!(
                        "{label} 的 types 含非法值 `{t}`，可选值为 file / dir / back / drive"
                    ));
                }
            }
            for e in &r.exts {
                if e.trim().trim_start_matches('.').is_empty() {
                    errors.push(format!("{label} 的 exts 含空扩展名 `{e}`"));
                }
            }
        }

        for (i, h) in self.handlers.iter().enumerate() {
            let label = format!("第 {} 条 handler 规则（match='{}'）", i + 1, h.match_expr);
            if h.match_expr.split('|').all(|s| s.trim().is_empty()) {
                errors.push(format!("{label} 的 match 不能为空"));
            }
            match h.action {
                HandlerAction::Group => match &h.group {
                    None => errors.push(format!("{label} 为 action='group'，必须指定 group 字段")),
                    Some(gid) if !id_to_idx.contains_key(gid.as_str()) => {
                        errors.push(format!("{label} 引用的目标分组 `{gid}` 不存在"));
                    }
                    _ => {}
                },
                HandlerAction::Keep | HandlerAction::Block => {
                    if h.group.is_some() {
                        errors.push(format!(
                            "{label} 的 action 为 keep/block，不应设置 group 字段"
                        ));
                    }
                }
            }
            for t in &h.types {
                if !valid_types.contains(&t.as_str()) {
                    errors.push(format!(
                        "{label} 的 types 含非法值 `{t}`，可选值为 file / dir / back / drive"
                    ));
                }
            }
            for e in &h.exts {
                if e.trim().trim_start_matches('.').is_empty() {
                    errors.push(format!("{label} 的 exts 含空扩展名 `{e}`"));
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(ConfigError { errors })
        }
    }
}
