/// 将 `a|b|c` 形式的表达式拆分为小写非空模式列表。
pub fn split_patterns(expr: &str) -> Vec<String> {
    expr.split('|')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 大小写无关匹配任意一个模式（调用方需传入已小写的 patterns）。
pub fn any_pattern_matches(patterns: &[String], text_lowercase: &str) -> bool {
    patterns
        .iter()
        .any(|p| pattern_matches_lower(p, text_lowercase))
}

/// 单个模式的匹配：不含 `*` 走子串快路径，含 `*` 走双指针贪心匹配。
/// 说明：在 UTF-8 字节切片上做通配匹配是安全的，因为非 `*` 字面量都是合法 UTF-8 序列，
/// 其首字节不可能出现在多字节字符的续字节位置，不会从字符中间切入。
pub fn pattern_matches_lower(pattern: &str, text_lower: &str) -> bool {
    if !pattern.contains('*') {
        return text_lower.contains(pattern);
    }
    wildcard_bytes(pattern.as_bytes(), text_lower.as_bytes())
}

fn wildcard_bytes(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let (mut star, mut retry) = (usize::MAX, 0usize);

    while si < s.len() {
        if pi < p.len() && p[pi] != b'*' && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            pi += 1;
            retry = si;
        } else if star != usize::MAX {
            pi = star + 1;
            retry += 1;
            si = retry;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pat: &str, text: &str) -> bool {
        pattern_matches_lower(&pat.to_lowercase(), &text.to_lowercase())
    }

    #[test]
    fn plain_substring_case_insensitive() {
        assert!(m("7-Zip", "用 7-ZIP 解压到此处"));
        assert!(m("网盘", "百度网盘上传"));
        assert!(!m("WinRAR", "7-Zip"));
    }

    #[test]
    fn wildcard_stars() {
        assert!(m("*压缩*", "一键压缩并分享"));
        assert!(m("用*打开", "用 Visual Studio Code 打开"));
        assert!(!m("用*打开", "打开方式"));
        assert!(m("*", "任意文本"));
        assert!(m("***", "abc"));
    }

    #[test]
    fn question_mark_is_literal_not_wildcard() {
        // SRS 只承诺 `*` 通配符，`?` 视为普通字符
        assert!(m("压缩?", "压缩?文件"));
        assert!(!m("压缩?", "压缩包"));
    }

    #[test]
    fn utf8_never_matches_mid_character() {
        // `*` 后接一个 UTF-8 字节序列，应始终对齐字符边界
        assert!(m("汉*字", "汉字"));
        assert!(m("*字", "汉字"));
        assert!(!m("*字", "汉"));
    }

    #[test]
    fn multi_pattern_or() {
        let pats = split_patterns(" QQ | 网盘 |  ");
        assert_eq!(pats, vec!["qq", "网盘"]);
        assert!(any_pattern_matches(&pats, "腾讯qq分享"));
        assert!(any_pattern_matches(&pats, "百度网盘"));
        assert!(!any_pattern_matches(&pats, "记事本"));
    }
}
