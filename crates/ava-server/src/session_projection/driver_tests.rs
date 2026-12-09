//! driver 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use ava_harness::transcript::projection::{ProjectionKey, SessionHeader, SessionProjection};
use ava_harness::transcript::TranscriptContextUsage;
use ava_harness::transcript::TranscriptItem;
use serde_json::json;

use super::SessionProjectionDriver;
use crate::session_projection::units::context_usage::ContextUsageProjection;

fn header() -> SessionHeader {
    SessionHeader {
        session_id: "driver-test".to_string(),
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

/// 冷读水合：replay 把既有 items 折叠到当前水位，视图 = 最后一条 usage。
#[test]
fn replay_hydrates_state_and_watermark() {
    let mut driver = SessionProjectionDriver::new(header());
    driver.replay(&[
        item_of("user"),
        result_item(300),
        item_of("assistant"),
        result_item(500),
    ]);
    assert_eq!(driver.as_of_seq(), 4);
    assert_eq!(
        driver.context_usage_view(),
        Some(TranscriptContextUsage {
            used_tokens: 500,
            max_tokens: 1000,
            used_percent: 50,
        })
    );
}

/// 冷读水合同步折叠 TurnStats：轮次计数 + 锚点口径 token 累积。
#[test]
fn replay_hydrates_turn_stats() {
    let mut driver = SessionProjectionDriver::new(header());
    driver.replay(&[result_item(300), item_of("user"), result_item(500)]);
    assert_eq!(
        driver.turn_stats_view(),
        crate::session_projection::units::turn_stats::TurnStatsView {
            turns_executed: 2,
            tokens_used: 500, // 首锚整段 300 + 增量 200
        }
    );
}

/// 增量折叠 TurnStats：result 计轮次，非 result 不改状态；压缩边界
/// （占用回落）增量归零并重置锚点。
#[test]
fn on_append_folds_turn_stats_with_anchor_resume() {
    let mut driver = SessionProjectionDriver::new(header());
    driver.on_append(&result_item(700));
    driver.on_append(&item_of("user"));
    assert_eq!(
        driver.turn_stats_view(),
        crate::session_projection::units::turn_stats::TurnStatsView {
            turns_executed: 1,
            tokens_used: 700,
        }
    );
    // 压缩边界：占用回落 → 增量归零，锚点重置；后续回合从新锚点续算。
    driver.on_append(&result_item(100));
    driver.on_append(&result_item(300));
    assert_eq!(
        driver.turn_stats_view(),
        crate::session_projection::units::turn_stats::TurnStatsView {
            turns_executed: 3,
            tokens_used: 900, // 700 + 0 + 200
        }
    );
}

/// 增量发布（Phase 3）：逐键 whole-value delta + 水位；视图未变的键抑制
/// （发布去重），每个键首次折叠总是发布。
#[test]
fn on_append_emits_deltas_with_suppression() {
    let mut driver = SessionProjectionDriver::new(header());
    // 首个事件：两键均首次发布（context_usage = null，turn_stats = 初值）。
    let deltas = driver.on_append(&item_of("user"));
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0].key, ProjectionKey::ContextUsage);
    assert_eq!(deltas[0].as_of_seq, 1);
    assert_eq!(deltas[0].value, serde_json::Value::Null);
    assert_eq!(deltas[1].key, ProjectionKey::TurnStats);
    assert_eq!(
        deltas[1].value,
        json!({"turns_executed": 0, "tokens_used": 0})
    );
    // 视图未变：两键均抑制。
    assert!(driver.on_append(&item_of("assistant")).is_empty());
    // usage 出现：两键同时发布（context_usage null → 三元组；turn_stats
    // 首个锚点整计 300）。
    let deltas = driver.on_append(&result_item(300));
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0].key, ProjectionKey::ContextUsage);
    assert_eq!(
        deltas[0].value,
        json!({"used_tokens": 300, "max_tokens": 1000, "used_percent": 30})
    );
    assert_eq!(deltas[1].key, ProjectionKey::TurnStats);
    assert_eq!(
        deltas[1].value,
        json!({"turns_executed": 1, "tokens_used": 300})
    );
    // 无 usage 事件：两键均抑制。
    assert!(driver.on_append(&item_of("user")).is_empty());
    // 新 usage：两键同时发布（whole-value 替换 + 锚点差值续算）。
    let deltas = driver.on_append(&result_item(700));
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0].as_of_seq, 5);
    assert_eq!(
        deltas[0].value,
        json!({"used_tokens": 700, "max_tokens": 1000, "used_percent": 70})
    );
    assert_eq!(deltas[1].as_of_seq, 5);
    assert_eq!(
        deltas[1].value,
        json!({"turns_executed": 2, "tokens_used": 700})
    );
    assert_eq!(driver.as_of_seq(), 5);
    assert_eq!(
        driver.context_usage_view(),
        Some(TranscriptContextUsage {
            used_tokens: 700,
            max_tokens: 1000,
            used_percent: 70,
        })
    );
}

/// 基线快照（Phase 3 ws baseline 下发形状）：全投影整体值 + 水位。
#[test]
fn snapshot_reflects_folded_state_and_watermark() {
    let mut driver = SessionProjectionDriver::new(header());
    driver.replay(&[result_item(300)]);
    let snap = driver.snapshot();
    assert_eq!(snap.as_of_seq, 1);
    assert_eq!(
        snap.values.get(&ProjectionKey::ContextUsage),
        Some(&json!({"used_tokens": 300, "max_tokens": 1000, "used_percent": 30}))
    );
    assert_eq!(
        snap.values.get(&ProjectionKey::TurnStats),
        Some(&json!({"turns_executed": 1, "tokens_used": 300}))
    );
}

/// 驱动器状态与投影单元契约一致（init 默认态 = 空 usage）。
#[test]
fn driver_starts_from_projection_init_state() {
    let driver = SessionProjectionDriver::new(header());
    assert_eq!(driver.as_of_seq(), 0);
    assert_eq!(driver.context_usage_view(), None);
    assert_eq!(
        <ContextUsageProjection as SessionProjection>::KEY,
        ava_harness::transcript::projection::ProjectionKey::ContextUsage
    );
}
