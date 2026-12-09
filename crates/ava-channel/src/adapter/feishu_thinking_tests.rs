//! `feishu_thinking` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn composed_text_includes_status_line_replacement_semantics() {
    let mut state = StreamState {
        card_id: "om".to_string(),
        backend: StreamingBackend::MessagePatch,
        ids: CardKitIds::default(),
        last_update: Instant::now(),
        started_at: Instant::now(),
        thinking: String::new(),
        answer: "answer".to_string(),
        status_line: Some("📖 read_file: a.rs".to_string()),
    };
    assert_eq!(state.composed_text(), "answer\n\n📖 read_file: a.rs");
    // 单行替换式：状态行整体覆盖，不追加新行。
    state.status_line = Some("🧩 other".to_string());
    assert_eq!(state.composed_text(), "answer\n\n🧩 other");
}

#[test]
fn degrade_downgrades_cardkit_once_then_stops() {
    assert_eq!(
        degrade_backend(&StreamingBackend::CardKit {
            card_id: "cd_1".to_string(),
        }),
        Some(StreamingBackend::MessagePatch)
    );
    // 已降级：无更下一级（本回合不再重试 CardKit）。
    assert_eq!(degrade_backend(&StreamingBackend::MessagePatch), None);
}

#[test]
fn split_short_text_is_single_chunk() {
    assert_eq!(split_utf8_chunks("hello", 100), vec!["hello"]);
    // 空文本：单个空块。
    assert_eq!(split_utf8_chunks("", 100), vec![""]);
}

#[test]
fn split_multiline_prefers_line_boundaries() {
    let text = "aaa\nbbb\nccc\n";
    // 上限刚好容纳前两行（含行尾换行）。
    assert_eq!(
        split_utf8_chunks(text, 8),
        vec!["aaa\nbbb\n", "ccc\n"]
    );
}

#[test]
fn split_single_overlong_line_is_hard_split() {
    let line = "x".repeat(250);
    let chunks = split_utf8_chunks(&line, 100);
    assert_eq!(chunks, vec!["x".repeat(100), "x".repeat(100), "x".repeat(50)]);
}

#[test]
fn split_respects_utf8_char_boundaries() {
    // 每个汉字 3 字节：34 个汉字 = 102 字节 > 100 上限，硬切不劈开字符。
    let text = "汉".repeat(34);
    let chunks = split_utf8_chunks(&text, 100);
    assert_eq!(chunks.join(""), text);
    assert!(chunks.iter().all(|c| c.chars().all(|ch| ch == '汉')));
}
