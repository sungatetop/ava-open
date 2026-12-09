//! `compose` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn compose_only_answer_is_unchanged() {
    assert_eq!(compose_card_text("", "hello", /*status_line*/ None), "hello");
    assert_eq!(compose_card_text("", "", /*status_line*/ None), "");
}

#[test]
fn compose_only_thinking_is_blockquote() {
    assert_eq!(
        compose_card_text("line1\nline2", "", /*status_line*/ None),
        "> 💭 **Thinking**\n> line1\n> line2"
    );
}

#[test]
fn compose_both_uses_horizontal_rule() {
    assert_eq!(
        compose_card_text("thinking", "answer", /*status_line*/ None),
        "> 💭 **Thinking**\n> thinking\n\n---\n\nanswer"
    );
}

#[test]
fn compose_prefixes_empty_lines_with_quote_marker() {
    assert_eq!(
        compose_card_text("a\n\nb", "c", /*status_line*/ None),
        "> 💭 **Thinking**\n> a\n> \n> b\n\n---\n\nc"
    );
}

#[test]
fn compose_appends_status_line_at_tail() {
    // thinking + 正文 + 状态行：末尾以 `\n\n` 追加。
    assert_eq!(
        compose_card_text("t", "a", Some("🔎 web_search: q")),
        "> 💭 **Thinking**\n> t\n\n---\n\na\n\n🔎 web_search: q"
    );
    // 仅 thinking + 状态行。
    assert_eq!(
        compose_card_text("t", "", Some("🧩 tool")),
        "> 💭 **Thinking**\n> t\n\n🧩 tool"
    );
    // base 为空：裸状态行。
    assert_eq!(compose_card_text("", "", Some("🧩 tool")), "🧩 tool");
    // 空状态行：不产生尾随分隔。
    assert_eq!(compose_card_text("", "a", Some("")), "a");
}

#[test]
fn tool_emoji_maps_category_table() {
    // 表驱动：类别 → emoji（按子串类别归一），含大小写不敏感与 fallback。
    let cases = [
        ("run_command", "🛠️"),
        ("bash", "🛠️"),
        ("terminal_open", "⌨️"),
        ("process_list", "🧰"),
        ("READ_FILE", "📖"),
        ("write_file", "✍️"),
        ("edit_file", "📝"),
        ("apply_patch", "🩹"),
        ("web_search", "🔎"),
        ("memory_search", "🧠"),
        ("web_fetch", "📄"),
        ("browser_navigate", "🌐"),
        ("view_image", "🖼️"),
        ("attach_file", "📎"),
        ("send_message", "✉️"),
        ("sessions_send", "📨"),
        ("list_files", "🗂️"),
        ("update_plan", "📋"),
        ("mystery_tool", "🧩"),
    ];
    for (name, emoji) in cases {
        assert_eq!(tool_emoji(name), emoji, "tool: {name}");
    }
}

#[test]
fn tool_detail_prefers_known_keys_in_priority_order() {
    // 键优先序：path 先于 query（按 TOOL_DETAIL_KEYS 顺序，与 JSON
    // 键的书写顺序无关）。
    assert_eq!(
        tool_detail(Some(r#"{"query":"x","path":"a.rs"}"#)),
        Some("a.rs".to_string())
    );
    // JSON 字符串参数：直接取值。
    assert_eq!(tool_detail(Some(r#""raw""#)), Some("raw".to_string()));
}

#[test]
fn tool_detail_falls_back_and_truncates() {
    // 对象无匹配键：整串紧凑截断。
    assert_eq!(
        tool_detail(Some(r#"{"zzz":"v"}"#)),
        Some(r#"{"zzz":"v"}"#.to_string())
    );
    // 已知键存在但值为空：回落整串（确定性优先，不猜语义）。
    assert_eq!(
        tool_detail(Some(r#"{"path":""}"#)),
        Some(r#"{"path":""}"#.to_string())
    );
    // 超长截断：UTF-8 边界安全，≤120 字节。
    let long = serde_json::json!({ "command": "汉".repeat(100) }).to_string();
    let out = tool_detail(Some(&long)).expect("detail");
    assert!(out.len() <= 120);
    assert!(out.is_char_boundary(out.len()));
}

#[test]
fn tool_detail_none_for_empty_shapes() {
    assert_eq!(tool_detail(None), None);
    assert_eq!(tool_detail(Some("")), None);
    assert_eq!(tool_detail(Some("null")), None);
    assert_eq!(tool_detail(Some("{}")), None);
}

#[test]
fn tool_status_line_formats_label_and_detail() {
    assert_eq!(
        tool_status_line("read_file", Some(r#"{"path":"src/main.rs"}"#)),
        "📖 read_file: src/main.rs"
    );
    // 完成态（无 args）：裸 `{emoji} {label}`（完成停留形态）。
    assert_eq!(tool_status_line("mystery", None), "🧩 mystery");
}

#[test]
fn thinking_display_short_is_verbatim() {
    assert_eq!(thinking_display("short"), "short");
}

#[test]
fn thinking_display_over_budget_keeps_tail_lines() {
    let a = "a".repeat(600);
    let b = "b".repeat(600);
    let out = thinking_display(&format!("{a}\n{b}"));
    // 前缀省略标记 + 仅保留尾部完整行。
    assert!(out.starts_with('…'));
    assert!(out.contains(&b));
    assert!(!out.contains(&a));
    assert!(out.len() <= 1_200 + 3);
}

#[test]
fn thinking_display_single_overlong_line_hard_tail() {
    let line = "长".repeat(1000); // 3000 字节
    let out = thinking_display(&line);
    assert!(out.starts_with('…'));
    assert!(out.len() <= 1_200 + 3);
    assert!(out.contains("长"));
}
