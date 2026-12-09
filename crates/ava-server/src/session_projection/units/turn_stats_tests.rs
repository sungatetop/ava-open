//! turn_stats 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use ava_harness::transcript::projection::{ProjectionKey, SessionProjection};
use ava_harness::transcript::TranscriptContextUsage;
use ava_harness::transcript::TranscriptItem;

use super::{TurnStatsProjection, TurnStatsState, TurnStatsView};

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

fn result_item(used: Option<u32>) -> TranscriptItem {
    TranscriptItem {
        item_type: "result".to_string(),
        context_usage: used.map(|used_tokens| TranscriptContextUsage {
            used_tokens,
            max_tokens: 2000,
            used_percent: used_tokens / 20,
        }),
        ..item_of("result")
    }
}

/// 非 result 事件不改状态（发布抑制前提：apply 必须是纯函数）。
#[test]
fn non_result_items_leave_state_untouched() {
    let mut state = TurnStatsState::default();
    for item_type in ["user", "assistant", "tool_call", "tool_result", "notice"] {
        TurnStatsProjection::apply(&mut state, &item_of(item_type));
    }
    assert_eq!(state, TurnStatsState::default());
}

/// 每条 result 计 1 轮；无 usage 的 result 只计数不动锚点。
#[test]
fn result_items_count_turns_without_usage_anchor() {
    let mut state = TurnStatsState::default();
    TurnStatsProjection::apply(&mut state, &result_item(Some(300)));
    TurnStatsProjection::apply(&mut state, &result_item(None));
    TurnStatsProjection::apply(&mut state, &result_item(Some(450)));
    assert_eq!(state.turns_executed, 3);
    // 首锚整段计入（300），无 usage 不动锚点，后续锚点差 +150。
    assert_eq!(state.tokens_used, 450);
    assert_eq!(state.last_anchor_tokens, Some(450));
}

/// 锚点口径增量累加：tokens_used = 相邻占用的单调增长部分之和。
#[test]
fn anchor_delta_accumulates_monotonic_growth() {
    let mut state = TurnStatsState::default();
    for used in [100, 150, 400] {
        TurnStatsProjection::apply(&mut state, &result_item(Some(used)));
    }
    assert_eq!(state.turns_executed, 3);
    assert_eq!(state.tokens_used, 100 + 50 + 250);
    assert_eq!(
        TurnStatsProjection::view(&state),
        TurnStatsView {
            turns_executed: 3,
            tokens_used: 400,
        }
    );
}

/// 压缩边界后的锚点续算：占用回落使增量归零并重置锚点，低水位继续累加。
#[test]
fn compaction_boundary_resumes_from_new_anchor() {
    let mut state = TurnStatsState::default();
    // 压缩前：占用推至 1800（锚点 1800，累计 1800）。
    TurnStatsProjection::apply(&mut state, &result_item(Some(1800)));
    // 压缩发生：下一条 result 占用回落至 300 → 增量归零，锚点重置。
    TurnStatsProjection::apply(&mut state, &result_item(Some(300)));
    assert_eq!(state.tokens_used, 1800);
    assert_eq!(state.last_anchor_tokens, Some(300));
    // 压缩后回合：从新锚点 300 继续累加（+600）。
    TurnStatsProjection::apply(&mut state, &result_item(Some(900)));
    assert_eq!(state.tokens_used, 2400);
    assert_eq!(state.turns_executed, 3);
}

/// State serde JSON 往返无损（持久缓存前提，契约不变量）。
#[test]
fn state_survives_serde_roundtrip() {
    let mut state = TurnStatsState::default();
    TurnStatsProjection::apply(&mut state, &result_item(Some(1200)));
    TurnStatsProjection::apply(&mut state, &result_item(Some(1500)));
    let json = serde_json::to_string(&state).unwrap_or_default();
    let restored: TurnStatsState = serde_json::from_str(&json).unwrap_or_default();
    assert_eq!(restored, state);
}

/// 投影键契约：封闭枚举的 TurnStats 变体。
#[test]
fn projection_key_is_turn_stats() {
    assert_eq!(
        <TurnStatsProjection as SessionProjection>::KEY,
        ProjectionKey::TurnStats
    );
}
