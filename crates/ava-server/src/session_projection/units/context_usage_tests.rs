//! context_usage 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use ava_harness::transcript::projection::{SessionHeader, SessionProjection};
use ava_harness::transcript::{TranscriptContextUsage, TranscriptItem};

use super::ContextUsageProjection;

fn header() -> SessionHeader {
    SessionHeader {
        session_id: "ctx-test".to_string(),
        created_at_ms: 0,
        workspace_root: String::new(),
    }
}

fn item_of(item_type: &str) -> TranscriptItem {
    TranscriptItem {
        item_type: item_type.to_string(),
        uuid: None,
        parent_uuid: None,
        message: None,
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

fn result_item(used: u32) -> TranscriptItem {
    TranscriptItem {
        item_type: "result".to_string(),
        uuid: None,
        parent_uuid: None,
        message: None,
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: Some(TranscriptContextUsage {
            used_tokens: used,
            max_tokens: 1000,
            used_percent: used / 10,
        }),
        error: None,
        ts_ms: None,
    }
}

/// whole-value 折叠：result item 的 usage 整体替换状态（非增量合并），
/// State 的 serde 往返保持一致（供未来落盘缓存）。
#[test]
fn whole_value_fold_and_serde_roundtrip() {
    let mut state = ContextUsageProjection::init(&header());
    assert_eq!(state, None);

    ContextUsageProjection::apply(&mut state, &result_item(300));
    assert_eq!(
        ContextUsageProjection::view(&state),
        Some(TranscriptContextUsage {
            used_tokens: 300,
            max_tokens: 1000,
            used_percent: 30,
        })
    );

    // 携带新 usage 的 result：整体替换，不合并。
    ContextUsageProjection::apply(&mut state, &result_item(650));
    assert_eq!(
        ContextUsageProjection::view(&state),
        Some(TranscriptContextUsage {
            used_tokens: 650,
            max_tokens: 1000,
            used_percent: 65,
        })
    );

    // serde 往返（State 可序列化）。
    let json = serde_json::to_string(&state).expect("序列化");
    let restored: <ContextUsageProjection as SessionProjection>::State =
        serde_json::from_str(&json).expect("反序列化");
    assert_eq!(restored, state);
}

/// 无关事件不改状态：非 result item 与无 usage 的 result 均不触碰折叠态。
#[test]
fn unrelated_items_leave_state_untouched() {
    let mut state = ContextUsageProjection::init(&header());
    ContextUsageProjection::apply(&mut state, &result_item(420));

    for item_type in ["user", "assistant", "summary", "result"] {
        ContextUsageProjection::apply(&mut state, &item_of(item_type));
    }

    assert_eq!(
        ContextUsageProjection::view(&state),
        Some(TranscriptContextUsage {
            used_tokens: 420,
            max_tokens: 1000,
            used_percent: 42,
        })
    );
}
