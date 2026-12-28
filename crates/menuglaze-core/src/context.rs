use crate::config::{ExtMatch, SelMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneKind {
    File,
    Dir,
    Back,
    Drive,
}

impl SceneKind {
    pub fn from_str_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "file" => Some(Self::File),
            "dir" => Some(Self::Dir),
            "back" => Some(Self::Back),
            "drive" => Some(Self::Drive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Dir => "dir",
            Self::Back => "back",
            Self::Drive => "drive",
        }
    }
}

/// 一次右键的上下文信息（纯数据，可在非 Windows 平台测试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneContext {
    pub kind: SceneKind,
    pub count: usize,
    /// 小写且带 `.` 前缀的扩展名列表（来自选中的文件样本）。
    pub exts: Vec<String>,
}

impl SceneContext {
    pub fn file_single(ext: &str) -> Self {
        Self {
            kind: SceneKind::File,
            count: 1,
            exts: vec![ext.to_lowercase()],
        }
    }

    pub fn back() -> Self {
        Self {
            kind: SceneKind::Back,
            count: 0,
            exts: Vec::new(),
        }
    }

    pub fn matches_mode(&self, mode: SelMode) -> bool {
        match mode {
            SelMode::Any => true,
            SelMode::Single => self.count <= 1,
            SelMode::Multiple => self.count >= 2,
        }
    }

    pub fn matches_exts(&self, rule_exts: &[String], ext_match: ExtMatch) -> bool {
        if rule_exts.is_empty() {
            return true;
        }
        if self.exts.is_empty() {
            return false;
        }
        match ext_match {
            ExtMatch::Any => rule_exts.iter().any(|re| self.exts.contains(re)),
            ExtMatch::All => self.exts.iter().all(|se| rule_exts.contains(se)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_matching() {
        let s = SceneContext::file_single(".zip");
        assert!(s.matches_mode(SelMode::Single));
        assert!(!s.matches_mode(SelMode::Multiple));

        let multi = SceneContext {
            kind: SceneKind::File,
            count: 3,
            exts: vec![".zip".into()],
        };
        assert!(multi.matches_mode(SelMode::Multiple));
        assert!(!multi.matches_mode(SelMode::Single));
    }

    #[test]
    fn ext_any_vs_all() {
        let exts_rule = vec![".jpg".to_string(), ".png".to_string()];
        let multi_mixed = SceneContext {
            kind: SceneKind::File,
            count: 2,
            exts: vec![".jpg".into(), ".png".into()],
        };
        assert!(multi_mixed.matches_exts(&exts_rule, ExtMatch::Any));
        assert!(multi_mixed.matches_exts(&exts_rule, ExtMatch::All));

        let mixed_with_txt = SceneContext {
            kind: SceneKind::File,
            count: 2,
            exts: vec![".jpg".into(), ".txt".into()],
        };
        assert!(mixed_with_txt.matches_exts(&exts_rule, ExtMatch::Any));
        assert!(!mixed_with_txt.matches_exts(&exts_rule, ExtMatch::All));

        // 背景右键没有扩展名，配置了 exts 的规则不应命中背景
        assert!(!SceneContext::back().matches_exts(&exts_rule, ExtMatch::Any));
    }
}
