//! `prompt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn compact_instruction_contains_analysis_and_summary() {
    let prompt = get_compact_instruction(None);
    assert!(prompt.contains("<analysis>"));
    assert!(prompt.contains("<summary>"));
    assert!(prompt.contains("Primary Request"));
    assert!(prompt.contains("Files and Code Sections"));
}

#[test]
fn compact_instruction_with_custom_instructions() {
    let prompt = get_compact_instruction(Some("Focus on security issues"));
    assert!(prompt.contains("Focus on security issues"));
}

#[test]
fn compact_instruction_is_trailing_form() {
    // 末尾追加形态：指向「上方历史」而非前置说明；不携带旧版前置/历史引导行。
    let prompt = get_compact_instruction(None);
    assert!(prompt.starts_with("The conversation history is provided in the messages above."));
    assert!(!prompt.contains("Conversation history:"));
    assert!(prompt.contains("Do NOT call any tools"));
    assert!(prompt.contains("Tool calls will be REJECTED"));
}

#[test]
fn compact_instruction_records_user_feedback_and_merges_checkpoints() {
    // dsh 对齐的两条规则：用户纠正忠实记录 + 先前检查点合并。
    let prompt = get_compact_instruction(None);
    assert!(prompt
        .contains("Faithfully record any explicit user feedback, corrections, or preferences"));
    assert!(prompt.contains("do NOT copy them verbatim"));
    assert!(prompt.contains("merge them into this single consolidated summary"));
    // 第 6 段与检查点规则的冲突消解：检查点消息按合并语义处理，不逐条列出。
    assert!(prompt.contains("the checkpoint rule below"));
}

#[test]
fn format_compact_summary_strips_analysis() {
    let raw = "<analysis>\nSome analysis here\n</analysis>\n\n<summary>\n1. Primary Request: fix bug\n2. Files: src/main.rs\n</summary>";
    let formatted = format_compact_summary(raw);
    assert!(!formatted.contains("<analysis>"));
    assert!(!formatted.contains("Some analysis here"));
    assert!(formatted.contains("fix bug"));
    assert!(formatted.contains("src/main.rs"));
}

#[test]
fn format_compact_summary_no_tags() {
    // 如果没有标签，应返回原文本
    let raw = "just a plain summary";
    assert_eq!(format_compact_summary(raw), raw);
}

#[test]
fn format_compact_summary_truncated_response_keeps_summary_body() {
    // 截断响应（有 <summary> 无 </summary>）：取其后残缺正文，
    // 丢弃前置 analysis 碎片，绝不回退整段原文。
    let raw = "<analysis>\npartial analysis fragment...\n<summary>\n1. Primary Request: fix bug\n2. Files: src/ma";
    let formatted = format_compact_summary(raw);
    assert!(!formatted.contains("analysis"));
    assert!(!formatted.contains("<summary>"));
    assert!(formatted.starts_with("1. Primary Request"));
    assert!(formatted.ends_with("src/ma"));
}

#[test]
fn format_compact_summary_orphan_tags_cleaned() {
    // 无 <summary> 的畸形输出：剥离成对 analysis 段，清理孤立标签残片。
    let raw = "kept text <analysis>dropped</analysis> more </summary> <analysis>unclosed";
    let formatted = format_compact_summary(raw);
    assert!(!formatted.contains("<analysis>"));
    assert!(!formatted.contains("dropped"));
    assert!(!formatted.contains("<summary>"));
    assert!(formatted.contains("kept text"));
    assert!(formatted.contains("more"));
    assert!(formatted.contains("unclosed"));
}

#[test]
fn get_compact_user_summary_message_contains_summary() {
    let msg = get_compact_user_summary_message("test summary", None);
    assert!(msg.contains("test summary"));
    assert!(msg.contains("ran out of context"));
}

#[test]
fn get_compact_user_summary_message_with_transcript() {
    let msg = get_compact_user_summary_message("test", Some("/path/to/transcript.jsonl"));
    assert!(msg.contains("/path/to/transcript.jsonl"));
}

#[test]
fn handoff_message_renders_note_and_files() {
    let msg = handoff_message("the note", &["a.rs".to_string(), "b.rs".to_string()]);
    assert!(msg.starts_with("Context window switched"));
    assert!(msg.contains("--- Handoff note ---\n\nthe note"));
    assert!(msg.contains("- a.rs"));
    assert!(msg.contains("- b.rs"));
    // 无文件时省略清单段。
    let bare = handoff_message("n", &[]);
    assert!(!bare.contains("Priority files"));
}
