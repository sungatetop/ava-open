//! `mod` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn persisted_compaction_json_roundtrips() {
    let payload = PersistedCompaction {
        summary: "summary text".into(),
        boundary: 12,
        boundary_tail: "tail fingerprint".into(),
        source: Arc::from("auto"),
        compaction_count: 3,
        pre_tokens: 180_000,
        post_tokens: 12_000,
        compacted_at: "2026-09-28T10:00:00+08:00".into(),
        messages_summarized: 12,
        reinject: Some(ReinjectAttachment {
            files: vec![ReinjectFile { path: "a.txt".into(), content: "content".into() }],
            plan: None,
        }),
    };
    let json = serde_json::to_string(&payload).unwrap_or_default();
    let back: PersistedCompaction =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("payload 应可回读: {e}"));
    assert_eq!(back, payload);
}

#[test]
fn persisted_compaction_backcompat_defaults() {
    // 旧 payload（无 messages_summarized / reinject）→ serde(default) 补缺省值，
    // 恢复读侧对历史 notice 保持兼容。
    let legacy = r#"{"summary":"s","boundary":1,"boundary_tail":"t","source":"auto","compaction_count":1,"pre_tokens":10,"post_tokens":2,"compacted_at":"2026-09-28T10:00:00+08:00"}"#;
    let back: PersistedCompaction =
        serde_json::from_str(legacy).unwrap_or_else(|e| panic!("旧 payload 应可解析: {e}"));
    assert_eq!(back.messages_summarized, 0);
    assert_eq!(back.reinject, None);
}

#[test]
fn persisted_context_switch_json_roundtrips() {
    let payload = PersistedContextSwitch {
        note: "handoff note".into(),
        files: vec!["a.rs".into(), "b.rs".into()],
        boundary: 34,
        boundary_tail: "tail fingerprint".into(),
        post_tokens: 2_400,
        switched_at: "2026-10-11T10:00:00+08:00".into(),
    };
    let json = serde_json::to_string(&payload).unwrap_or_default();
    let back: PersistedContextSwitch =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("payload 应可回读: {e}"));
    assert_eq!(back, payload);
}

#[test]
fn append_context_switch_notice_persists_new_context_item() {
    let dir = std::env::temp_dir().join(format!("ava_compaction_mod_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
    let payload = PersistedContextSwitch {
        note: "note body".into(),
        files: vec!["src/lib.rs".into()],
        boundary: 7,
        boundary_tail: "tail".into(),
        post_tokens: 900,
        switched_at: "2026-10-11T10:00:00+08:00".into(),
    };
    let session = std::sync::Mutex::new(
        crate::transcript::Session::start(&dir, &dir)
            .unwrap_or_else(|e| panic!("启动临时 transcript 失败: {e}")),
    );
    let notice_uuid = append_context_switch_notice(&session, &payload);
    assert!(!notice_uuid.is_empty());
    // notice item：item_type == "notice"、subtype == "new_context"、文本为 payload JSON。
    let session = session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let items: Vec<_> = session
        .items
        .iter()
        .filter(|item| item.uuid.as_deref() == Some(notice_uuid.as_str()))
        .collect();
    assert_eq!(items.len(), 1);
    let item = items[0];
    assert_eq!(item.item_type, "notice");
    assert_eq!(item.subtype.as_deref(), Some("new_context"));
    let text = item
        .message
        .as_ref()
        .and_then(|m| m.content.first())
        .map(|b| match b {
            crate::transcript::TranscriptBlock::Text { text } => text.clone(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let back: PersistedContextSwitch =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("notice 文本应可回读: {e}"));
    assert_eq!(back, payload);
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}
