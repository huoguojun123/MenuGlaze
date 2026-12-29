//! v1.0 统一右键项模型（不区分文件类别，一份 `entries` 清单跨所有右键场景共用）：
//! - COM 扩展：`uid = "handler:{CLSID}"`（大写花括号规范）。`top` 不写 Blocked（Explorer 原生顶层加载）；
//!   `group`/`hide` 写 HKCU Blocked（首屏零 COM 加载），`group` 悬停时懒加载，`hide` 仅 Shift 找回。
//! - 系统内置项：`uid = "sys:<wID>"`（如 `sys:18` 删除、`sys:20` 属性、`sys:25` 剪切）或 `sys:default_open`。
//!   部分系统动词 wID 不稳定时回退按精确标题识别（重命名、发送到、还原以前的版本等）。
//! - 其余静态/未知项：`uid = "title:<规范化标题>"`。仅作为显式覆盖键；运行时搬动在首帧前原样保留原命令 ID。

use crate::config::{Config, EntryAction, EntrySetting, ExtMatch, RuleAction, SelMode};
use crate::context::{SceneContext, SceneKind};
use crate::lazy_plan::normalize_clsid;
use crate::matcher::{any_pattern_matches, split_patterns};

pub const MENU_GLAZE_CLSID: &str = "{49356C7A-23F9-4E77-B27C-549D7830AA46}";

/// 规范化菜单标题：去 `&` 快捷键标记、去末尾单字母加速键括号（如 `(O)`）、去省略号、压缩空白并转小写。
pub fn normalize_title(raw: &str) -> String {
    let mut s: String = raw.chars().filter(|&c| c != '&').collect();
    s = s.trim().to_string();
    if s.ends_with("...") {
        s.truncate(s.len() - 3);
        s = s.trim().to_string();
    }
    // 去除末尾形如 (O) / （O） 的单字符快捷键提示
    for (open, close) in [('(', ')'), ('（', '）')] {
        if s.ends_with(close) {
            if let Some(pos) = s.rfind(open) {
                let inner = &s[pos + open.len_utf8()..s.len() - close.len_utf8()];
                if inner.chars().count() == 1 && !inner.contains(' ') {
                    s.truncate(pos);
                    s = s.trim().to_string();
                }
            }
        }
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn handler_uid(clsid: &str) -> String {
    format!("handler:{}", normalize_clsid(clsid))
}

struct SysSpec {
    uid: &'static str,
    id: Option<u32>,
    labels: &'static [&'static str],
    core_top: bool,
}

const SYS_SPECS: &[SysSpec] = &[
    SysSpec {
        uid: "sys:open",
        id: None,
        labels: &["打开", "open"],
        core_top: true,
    },
    SysSpec {
        uid: "sys:default_open",
        id: None,
        labels: &[],
        core_top: true,
    },
    SysSpec {
        uid: "sys:83",
        id: Some(83),
        labels: &["打开方式", "open with"],
        core_top: true,
    },
    SysSpec {
        uid: "sys:25",
        id: Some(25),
        labels: &["剪切", "cut"],
        core_top: true,
    },
    SysSpec {
        uid: "sys:26",
        id: Some(26),
        labels: &["复制", "copy"],
        core_top: true,
    },
    SysSpec {
        uid: "sys:18",
        id: Some(18),
        labels: &["删除", "delete"],
        core_top: true,
    },
    SysSpec {
        uid: "sys:20",
        id: Some(20),
        labels: &["属性", "properties"],
        core_top: true,
    },
    // 非核心系统项（默认收进系统选项分组）
    SysSpec {
        uid: "sys:17",
        id: Some(17),
        labels: &["创建快捷方式", "create shortcut"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:19",
        id: Some(19),
        labels: &["重命名", "rename"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:27",
        id: Some(27),
        labels: &["粘贴", "paste"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:29",
        id: Some(29),
        labels: &["还原以前的版本", "restore previous versions"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:77",
        id: Some(77),
        labels: &["发送到", "send to"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:79",
        id: Some(79),
        labels: &["移动到文件夹", "move to folder"],
        core_top: false,
    },
    SysSpec {
        uid: "sys:80",
        id: Some(80),
        labels: &["复制到文件夹", "copy to folder"],
        core_top: false,
    },
];

fn label_matches(label: &str, norm_title: &str) -> bool {
    // 发送到 / 打开方式 带子菜单或省略号时规范化后仍保持一致；允许标题以标签开头（如 “打开方式(多选)” 不误配，仅精确或标准尾随）
    label == norm_title
}

/// 识别系统内置项 uid；非内置系统项返回 None（交给 `title:...`）。
pub fn system_uid_for(command_id: u32, is_default: bool, title: &str) -> Option<String> {
    let nt = normalize_title(title);
    // 1. wID 与标签双重吻合（最可靠，避免第三方 COM 扩展碰巧拿到小 wID 被误判）
    for s in SYS_SPECS {
        if let Some(id) = s.id {
            if id == command_id && !nt.is_empty() && s.labels.iter().any(|l| label_matches(l, &nt))
            {
                return Some(s.uid.to_string());
            }
        }
    }
    // 2. 纯标签精确识别（兼容 wID 动态分配的系统动词，如 发送到/还原以前的版本）
    if !nt.is_empty() {
        for s in SYS_SPECS {
            if !s.labels.is_empty() && s.labels.iter().any(|l| label_matches(l, &nt)) {
                return Some(s.uid.to_string());
            }
        }
    }
    // 3. MFS_DEFAULT 默认项兜底
    if is_default {
        return Some("sys:default_open".to_string());
    }
    None
}

pub fn item_uid(command_id: u32, is_default: bool, title: &str) -> String {
    system_uid_for(command_id, is_default, title).unwrap_or_else(|| title_uid_for(title))
}

pub fn title_uid_for(title: &str) -> String {
    format!("title:{}", normalize_title(title))
}

pub fn is_core_top_uid(uid: &str) -> bool {
    SYS_SPECS.iter().any(|s| s.uid == uid && s.core_top)
}

pub fn group_exists(cfg: &Config, gid: &str) -> bool {
    cfg.groups.iter().any(|g| g.id == gid)
}

fn first_group_id(cfg: &Config) -> Option<String> {
    cfg.groups.first().map(|g| g.id.clone())
}

/// 按名称/标题关键字自动建议目标分组（优先匹配已存在的内置语义分组，再按分组标题包含匹配）。
pub fn auto_group_for_text(text: &str, cfg: &Config) -> Option<String> {
    let lower = text.to_lowercase();
    let buckets: &[(&str, &[&str])] = &[
        (
            "compress",
            &[
                "7-zip",
                "7zip",
                "winrar",
                "bandizip",
                "压缩",
                "解压",
                "zip",
                "rar",
                "peazip",
                "好压",
                "360压缩",
            ],
        ),
        (
            "cloud",
            &[
                "onedrive",
                "夸克",
                "网盘",
                "云同步",
                "上传",
                "百度",
                "阿里云",
                "115",
                "nas",
                "webdav",
                "sync",
                "cloud",
                "filesync",
                "drive",
            ],
        ),
        (
            "share",
            &[
                "分享",
                "发送给",
                "传给",
                "互传",
                "隔空",
                "airdrop",
                "share",
                "todesk",
                "qq",
                "微信",
                "wechat",
                "send to phone",
                "miui",
            ],
        ),
        (
            "security",
            &[
                "杀毒",
                "扫描病毒",
                "火绒",
                " defender",
                "unlocker",
                "解锁",
                "粉碎",
                "shred",
                "lockhunter",
                "杀毒扫描",
                "安全防护",
                "加密",
            ],
        ),
        (
            "tools",
            &[
                "edit with",
                "sublime",
                "notepad",
                "vscode",
                "vs code",
                "cursor",
                "格式化",
                "哈希",
                "hash",
                "crc",
                "转换",
                "convert",
                "格式工厂",
                "打开终端",
                "terminal",
                "git bash",
                "powershell",
                "chmod",
                "签名",
                "修复",
                "文件管理",
            ],
        ),
    ];
    for (gid, keys) in buckets {
        if group_exists(cfg, gid) && keys.iter().any(|k| lower.contains(k)) {
            return Some((*gid).to_string());
        }
    }
    // 再按分组标题反向包含匹配（用户自定义分组如“开发工具”可匹配标题中带“开发”的项——保守取分组标题长度>=2）
    for g in &cfg.groups {
        let gt = g.title.trim();
        if gt.chars().count() >= 2 && lower.contains(&gt.to_lowercase()) {
            return Some(g.id.clone());
        }
    }
    if group_exists(cfg, &cfg.minimal.other_group) && !cfg.minimal.other_group.is_empty() {
        return Some(cfg.minimal.other_group.clone());
    }
    first_group_id(cfg)
}

/// COM handler 的 Blocked 归宿解析（供 plan_lazy 与 desired_blocked_clsids 共用，保证两处一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerBlockPolicy {
    /// 不写 Blocked，Explorer 原生顶层加载。
    NativeTop,
    /// 写 Blocked 首屏跳过；Some(group_id) 表示进该懒加载分组，None 表示纯隐藏（Shift 找回）。
    Blocked(Option<String>),
}

pub fn handler_explicit_setting<'a>(cfg: &'a Config, clsid: &str) -> Option<&'a EntrySetting> {
    cfg.entries.get(&handler_uid(clsid))
}

pub fn default_handler_group(cfg: &Config, name: &str) -> Option<String> {
    if cfg.minimal.auto_classify {
        auto_group_for_text(name, cfg)
    } else if group_exists(cfg, &cfg.minimal.other_group) {
        Some(cfg.minimal.other_group.clone())
    } else {
        first_group_id(cfg)
    }
}

/// 名称维度（跨场景）的 Blocked 策略。
pub fn handler_block_policy(name: &str, clsid: &str, cfg: &Config) -> (HandlerBlockPolicy, bool) {
    if let Some(s) = handler_explicit_setting(cfg, clsid) {
        return (
            match s.action {
                EntryAction::Top => HandlerBlockPolicy::NativeTop,
                EntryAction::Hide => HandlerBlockPolicy::Blocked(None),
                EntryAction::Group => match &s.group {
                    Some(g) if group_exists(cfg, g) => HandlerBlockPolicy::Blocked(Some(g.clone())),
                    _ => HandlerBlockPolicy::NativeTop,
                },
            },
            true,
        );
    }

    let name_lc = name.to_lowercase();
    let clsid_lc = clsid.to_lowercase();
    for r in &cfg.handlers {
        let pats = split_patterns(&r.match_expr);
        if any_pattern_matches(&pats, &name_lc) || any_pattern_matches(&pats, &clsid_lc) {
            use crate::config::HandlerAction;
            return (
                match r.action {
                    HandlerAction::Keep => HandlerBlockPolicy::NativeTop,
                    HandlerAction::Block => HandlerBlockPolicy::Blocked(None),
                    HandlerAction::Group => match &r.group {
                        Some(g) if group_exists(cfg, g) => {
                            HandlerBlockPolicy::Blocked(Some(g.clone()))
                        }
                        _ => HandlerBlockPolicy::NativeTop,
                    },
                },
                true,
            );
        }
    }

    if cfg.minimal.enabled {
        return (
            HandlerBlockPolicy::Blocked(default_handler_group(cfg, name)),
            false,
        );
    }
    (HandlerBlockPolicy::NativeTop, false)
}

/// 顶层保留（未被 Blocked）的第三方 handler 名称通配模式，用于根菜单整理时避免误搬它们的原生子菜单项。
pub fn top_handler_protect_patterns(
    candidates: &[crate::lazy_plan::HandlerCandidate],
    cfg: &Config,
) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for c in candidates {
        if handler_block_policy(&c.name, &c.clsid, cfg).0 == HandlerBlockPolicy::NativeTop {
            let base = split_patterns(&c.name.to_lowercase());
            if !base.is_empty() {
                out.push(base);
            }
            let fuzzy = format!("*{}*", c.name.trim().to_lowercase());
            if c.name.trim().chars().count() >= 3 {
                out.push(vec![fuzzy]);
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootDecision {
    Keep,
    Hide,
    MoveTo(String),
}

fn rule_matches_scene(
    match_expr: &str,
    types: &[String],
    exts: &[String],
    ext_match: ExtMatch,
    mode: SelMode,
    title_lc: &str,
    scene: &SceneContext,
) -> bool {
    let pats = split_patterns(match_expr);
    if !pats.is_empty() && !any_pattern_matches(&pats, title_lc) {
        return false;
    }
    if !types.is_empty() {
        let kind_ok = types
            .iter()
            .filter_map(|t| SceneKind::from_str_key(t))
            .any(|k| k == scene.kind);
        if !kind_ok {
            return false;
        }
    }
    scene.matches_mode(mode) && scene.matches_exts(exts, ext_match)
}

/// 计算根菜单某个原生/静态项的归宿。优先级：显式 entries > 显式 [[rules]] > 极简默认策略。
pub fn plan_root_decision(
    command_id: u32,
    is_default: bool,
    title: &str,
    cfg: &Config,
    scene: &SceneContext,
    protect_pats: &[Vec<String>],
) -> RootDecision {
    let uid = item_uid(command_id, is_default, title);
    if let Some(s) = cfg.entries.get(&uid) {
        return match s.action {
            EntryAction::Top => RootDecision::Keep,
            EntryAction::Hide => RootDecision::Hide,
            EntryAction::Group => match &s.group {
                Some(g) if group_exists(cfg, g) => RootDecision::MoveTo(g.clone()),
                _ => RootDecision::Keep,
            },
        };
    }

    // 显式 [[rules]] 静态规则（保留 v0.3 兼容）
    let title_lc = title.to_lowercase();
    for r in &cfg.rules {
        if rule_matches_scene(
            &r.match_expr,
            &r.types,
            &r.exts,
            r.ext_match,
            r.mode,
            &title_lc,
            scene,
        ) {
            return match r.action {
                RuleAction::Hide => RootDecision::Hide,
                RuleAction::Move => match &r.group {
                    Some(g) if group_exists(cfg, g) => RootDecision::MoveTo(g.clone()),
                    _ => RootDecision::Keep,
                },
            };
        }
    }

    if !cfg.minimal.enabled {
        return RootDecision::Keep;
    }

    if is_core_top_uid(&uid) {
        return RootDecision::Keep;
    }

    if uid.starts_with("sys:") {
        if group_exists(cfg, &cfg.minimal.system_group) && !cfg.minimal.system_group.is_empty() {
            return RootDecision::MoveTo(cfg.minimal.system_group.clone());
        }
        return RootDecision::Keep;
    }

    // 非系统项：属于未 Blocked（顶层 Keep）的第三方 handler 原生项时不误搬
    for pats in protect_pats {
        if any_pattern_matches(pats, &title_lc) {
            return RootDecision::Keep;
        }
    }

    if cfg.minimal.auto_classify {
        if let Some(gid) = auto_group_for_text(title, cfg) {
            return RootDecision::MoveTo(gid);
        }
    }
    if group_exists(cfg, &cfg.minimal.other_group) && !cfg.minimal.other_group.is_empty() {
        return RootDecision::MoveTo(cfg.minimal.other_group.clone());
    }
    RootDecision::Keep
}

#[cfg(test)]
mod lnk_wid_reuse_tests {
    #[test]
    fn lnk_wid83_unpin_is_not_open_with() {
        assert_eq!(
            super::item_uid(83, false, "从任务栏取消固定(&K)"),
            super::title_uid_for("从任务栏取消固定(&K)")
        );
        assert_eq!(super::item_uid(83, false, "打开方式(&H)"), "sys:83");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_and_validate_toml;

    fn minimal_cfg() -> Config {
        parse_and_validate_toml(
            r##"
            [minimal]
            enabled = true
            system_group = "system"
            other_group = "more"
            auto_classify = true
            [[groups]]
            id = "compress"
            title = "压缩与解压"
            [[groups]]
            id = "system"
            title = "系统选项"
            [[groups]]
            id = "more"
            title = "更多工具"
            [entries."handler:{AAAA0000-0000-0000-0000-000000000001}"]
            action = "top"
            [entries."sys:19"]
            action = "top"
            [entries."title:codex"]
            action = "hide"
            "##,
        )
        .unwrap()
    }

    #[test]
    fn title_normalization_and_uid() {
        assert_eq!(normalize_title("打开(&O)"), "打开");
        assert_eq!(normalize_title("重命名(&M)"), "重命名");
        assert_eq!(normalize_title("Send  To..."), "send to");
        assert_eq!(item_uid(20, false, "属性(&R)"), "sys:20");
        assert_eq!(item_uid(1, true, "打开(&O)"), "sys:open");
        assert_eq!(
            item_uid(999, false, "创建快捷方式(&S)"),
            "sys:17",
            "wID 动态变化时应按系统标签识别"
        );
        assert_eq!(
            item_uid(555, false, "上传到夸克网盘"),
            "title:上传到夸克网盘"
        );
        // 第三方小 wID 不误判为系统项
        assert_eq!(item_uid(20, false, "7-Zip"), "title:7-zip");
    }

    #[test]
    fn minimal_root_policy_respects_explicit_entries() {
        let cfg = minimal_cfg();
        let sc = SceneContext::file_single(".exe");
        // 核心项默认留顶层
        for (id, t) in [
            (20u32, "属性"),
            (25, "剪切"),
            (26, "复制"),
            (18, "删除"),
            (83, "打开方式"),
        ] {
            assert_eq!(
                plan_root_decision(id, false, t, &cfg, &sc, &[]),
                RootDecision::Keep
            );
        }
        assert_eq!(
            plan_root_decision(1, true, "打开(&O)", &cfg, &sc, &[]),
            RootDecision::Keep
        );
        // 非核心系统项默认进 system，但显式 entries 的 sys:19 覆盖为 Keep
        assert_eq!(
            plan_root_decision(17, false, "创建快捷方式", &cfg, &sc, &[]),
            RootDecision::MoveTo("system".into())
        );
        assert_eq!(
            plan_root_decision(19, false, "重命名", &cfg, &sc, &[]),
            RootDecision::Keep
        );
        assert_eq!(
            plan_root_decision(29, false, "还原以前的版本", &cfg, &sc, &[]),
            RootDecision::MoveTo("system".into())
        );
        // 显式隐藏 + 自动归类
        assert_eq!(
            plan_root_decision(300, false, "Codex", &cfg, &sc, &[]),
            RootDecision::Hide
        );
        assert_eq!(
            plan_root_decision(301, false, "Bandizip 压缩", &cfg, &sc, &[]),
            RootDecision::MoveTo("compress".into())
        );
        assert_eq!(
            plan_root_decision(302, false, "未知工具XYZ", &cfg, &sc, &[]),
            RootDecision::MoveTo("more".into())
        );
        // Shift 时外层直接跳过整理，这里验证保护模式不误搬 Keep handler
        let prot = vec![split_patterns("未知工具")];
        assert_eq!(
            plan_root_decision(302, false, "未知工具XYZ", &cfg, &sc, &prot),
            RootDecision::Keep
        );
    }

    #[test]
    fn handler_block_policy_unified() {
        let cfg = minimal_cfg();
        // 显式 top 优先于 minimal 默认 Blocked
        let (p1, _) =
            handler_block_policy("SomeZip", "{AAAA0000-0000-0000-0000-000000000001}", &cfg);
        assert_eq!(p1, HandlerBlockPolicy::NativeTop);
        // 未显式配置的项在 minimal 模式下默认 Blocked 进自动分组或 more
        let (p2, explicit) =
            handler_block_policy("7-Zip", "{BBBB0000-0000-0000-0000-000000000002}", &cfg);
        assert!(!explicit);
        assert_eq!(p2, HandlerBlockPolicy::Blocked(Some("compress".into())));
    }
}
