//! `title_llm` 子模块单元测试（经 `#[path]` 挂载为 autotitle 兄弟测试模块）。
use super::title_llm::*;
use super::TITLE_MAX_CHARS;

#[test]
fn normalize_takes_first_non_empty_line() {
    assert_eq!(normalize("标题一\n标题二\n"), Some("标题一".to_string()));
    assert_eq!(
        normalize("\n\n  第二行才是标题  \n"),
        Some("第二行才是标题".to_string())
    );
}

#[test]
fn normalize_strips_ansi_and_control_chars() {
    // CSI 序列（颜色码）整体剥离。
    assert_eq!(
        normalize("\u{1b}[31m红色标题\u{1b}[0m"),
        Some("红色标题".to_string())
    );
    // 非 CSI 的 ESC 序列吞掉随后一个字符；C0/C1 控制字符剔除。
    assert_eq!(normalize("a\u{1b}b\u{7}c\u{9b}d"), Some("acd".to_string()));
}

#[test]
fn normalize_truncates_to_title_max_chars() {
    let long = "标".repeat(100);
    let t = normalize(&long).unwrap();
    assert_eq!(t.chars().count(), TITLE_MAX_CHARS + 1); // 上限 + 省略号
    assert!(t.ends_with('…'));
}

#[test]
fn normalize_empty_output_fails() {
    assert_eq!(normalize(""), None);
    assert_eq!(normalize("   \n  \n"), None);
    // 只剩控制字符 → 清洗后为空 → 失败。
    assert_eq!(normalize("\u{1b}[31m\u{1b}[0m"), None);
}

#[test]
fn normalize_strips_inline_think_block() {
    // 已闭合思考段：剥段体取剩余正文。
    assert_eq!(
        normalize("<think>\n用户问1+1，直接回答。\n</think>\n1+1等于2"),
        Some("1+1等于2".to_string())
    );
    // 思考段后无正文 → 清洗后为空 → 失败（走兜底标题）。
    assert_eq!(normalize("<think>只有思考</think>"), None);
    // 未闭合思考段：视为全部是思考内容 → 失败。
    assert_eq!(normalize("<think>\n思考被预算截断…"), None);
    // 无思考段的普通输出不受影响。
    assert_eq!(normalize("普通标题"), Some("普通标题".to_string()));
}

#[test]
fn cas_allow_covers_fallback_states_and_yields_to_rename() {
    let expected = "帮我写个爬虫…";
    assert!(cas_allow("", expected));
    assert!(cas_allow("新会话", expected));
    assert!(cas_allow(expected, expected));
    // 用户 rename 过 → 让位。
    assert!(!cas_allow("我的专属会话", expected));
}

#[test]
fn budget_input_truncates_by_chars_multibyte_safe() {
    let long = "汉".repeat(MAX_INPUT_CHARS + 100);
    let budgeted = budget_input(&long);
    assert_eq!(budgeted.chars().count(), MAX_INPUT_CHARS);
    // 多字节字符不被截半：仍可整串编码。
    assert_eq!(budgeted.chars().next_back(), Some('汉'));
    assert_eq!(budget_input("短消息"), "短消息");
}
