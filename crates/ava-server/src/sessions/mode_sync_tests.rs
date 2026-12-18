//! mode_sync 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use ava_harness::transcript::{
    read_items, Session, TranscriptBlock, TranscriptItem, TranscriptMessage, TranscriptRole,
};
use serial_test::serial;

use super::{hydrate_from_items, mode_change_text, parse_mode_change, MODE_CHANGED_KIND};
use crate::sessions::{ApprovalTier, WorkflowState};

/// 构造 notice transcript item（形态与 `Session::append_notice` 落盘一致）。
fn notice_item(text: &str) -> TranscriptItem {
    TranscriptItem {
        item_type: "notice".to_string(),
        uuid: Some("u1".to_string()),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::Notice,
            content: vec![TranscriptBlock::Text {
                text: text.to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: Some(MODE_CHANGED_KIND.to_string()),
        is_meta: Some(true),
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

#[test]
#[serial]
fn payload_roundtrip() {
    assert_eq!(
        parse_mode_change(&mode_change_text(WorkflowState::Plan, ApprovalTier::Auto)),
        Some((WorkflowState::Plan, ApprovalTier::Auto))
    );
    assert_eq!(
        parse_mode_change(&mode_change_text(WorkflowState::Normal, ApprovalTier::Full)),
        Some((WorkflowState::Normal, ApprovalTier::Full))
    );
    assert_eq!(
        parse_mode_change(&mode_change_text(
            WorkflowState::Normal,
            ApprovalTier::Custom
        )),
        Some((WorkflowState::Normal, ApprovalTier::Custom))
    );
}

#[test]
#[serial]
fn payload_shape() {
    let value: serde_json::Value =
        serde_json::from_str(&mode_change_text(WorkflowState::Plan, ApprovalTier::Manual))
            .expect("payload is valid json");
    assert_eq!(
        value,
        serde_json::json!({ "workflow": "plan", "tier": "manual" })
    );
}

#[test]
#[serial]
fn parse_rejects_invalid() {
    assert_eq!(parse_mode_change("not json"), None);
    assert_eq!(parse_mode_change("{}"), None);
    // 缺 tier 字段。
    assert_eq!(parse_mode_change(r#"{"workflow":"plan"}"#), None);
    // tier 侧无 plan 档（plan 属工作流轴）。
    assert_eq!(
        parse_mode_change(r#"{"workflow":"plan","tier":"plan"}"#),
        None
    );
    // 未知工作流枚举值。
    assert_eq!(
        parse_mode_change(r#"{"workflow":"paused","tier":"auto"}"#),
        None
    );
}

#[test]
#[serial]
fn hydrate_empty_and_without_notice() {
    assert_eq!(hydrate_from_items(&[]), None);
    let user = TranscriptItem {
        item_type: "user".to_string(),
        uuid: None,
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::User,
            content: vec![TranscriptBlock::Text {
                text: "hello".to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    assert_eq!(hydrate_from_items(&[user]), None);
}

#[test]
#[serial]
fn hydrate_latest_wins() {
    let older = notice_item(&mode_change_text(WorkflowState::Plan, ApprovalTier::Manual));
    let newer = notice_item(&mode_change_text(WorkflowState::Normal, ApprovalTier::Full));
    assert_eq!(
        hydrate_from_items(&[older, newer]),
        Some((WorkflowState::Normal, ApprovalTier::Full))
    );
}

#[test]
#[serial]
fn hydrate_skips_corrupt_notice() {
    let corrupt = notice_item("broken payload");
    let valid = notice_item(&mode_change_text(WorkflowState::Plan, ApprovalTier::Auto));
    assert_eq!(
        hydrate_from_items(&[valid, corrupt]),
        Some((WorkflowState::Plan, ApprovalTier::Auto))
    );
}

#[test]
#[serial]
fn hydrate_ignores_other_notice_kinds() {
    let mut compacted = notice_item("{}");
    compacted.subtype = Some("compacted".to_string());
    assert_eq!(hydrate_from_items(&[compacted]), None);
}

/// 集成形态：`Session::append_notice` 落盘 → `read_items` 回读 → 水合一致。
#[test]
#[serial]
fn hydrate_from_appended_session_file() {
    let dir = std::env::temp_dir().join(format!("ava_mode_sync_hydrate_{}", std::process::id()));
    let store_dir = dir.join("projects").join("p-fingerprint");
    let ws = dir.join("ws");
    std::fs::create_dir_all(&store_dir).expect("create temp store dir");
    let result = (|| -> Result<(), String> {
        let mut session = Session::open_or_start(&store_dir, &ws, "mode-sync-test-1")
            .map_err(|e| e.to_string())?;
        session
            .append_notice(
                &ava_harness::transcript::next_uuid(),
                MODE_CHANGED_KIND,
                &mode_change_text(WorkflowState::Plan, ApprovalTier::Manual),
            )
            .map_err(|e| e.to_string())?;
        let path = store_dir.join("mode-sync-test-1.jsonl");
        let items = read_items(&path).map_err(|e| e.to_string())?;
        assert_eq!(
            hydrate_from_items(&items),
            Some((WorkflowState::Plan, ApprovalTier::Manual))
        );
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result.expect("hydrate from appended session file");
}
