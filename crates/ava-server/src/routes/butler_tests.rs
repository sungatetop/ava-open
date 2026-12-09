//! `butler` 路由模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{parse_budget, validate_hhmm};
use serde_json::json;

#[test]
fn hhmm_accepts_valid_times() {
    for s in ["00:00", "23:59", "07:30", "23:00"] {
        assert!(validate_hhmm(s).is_ok(), "应接受合法时间 {s:?}");
    }
}

#[test]
fn hhmm_rejects_out_of_range_components() {
    assert!(validate_hhmm("25:00").is_err(), "小时超 23 应拒绝");
    assert!(validate_hhmm("12:60").is_err(), "分钟超 59 应拒绝");
    assert!(validate_hhmm("99:99").is_err(), "双超界应拒绝");
}

#[test]
fn hhmm_rejects_malformed_shapes() {
    assert!(validate_hhmm("7:30").is_err(), "缺前导零应拒绝");
    assert!(validate_hhmm("07-30").is_err(), "分隔符应拒绝");
    assert!(validate_hhmm("07:3").is_err(), "长度不足应拒绝");
    assert!(validate_hhmm("").is_err(), "空串应拒绝");
    assert!(validate_hhmm("aa:bb").is_err(), "非数字应拒绝");
    assert!(validate_hhmm("０７:30").is_err(), "全角数字应拒绝");
}

#[test]
fn budget_accepts_valid_and_fills_missing_fields_with_defaults() {
    let b = parse_budget(&json!({
        "max_dispatches_per_day": 10,
        "soft_cost_cents": 100,
        "hard_cost_cents": 300,
        "soft_minutes": 60,
        "hard_minutes": 180,
    }))
    .expect("合法预算应接受");
    assert_eq!((b.max_dispatches_per_day, b.hard_minutes), (10, 180));
    // 部分字段缺省 → 其余取缺省档（整体替换语义）。
    let partial = parse_budget(&json!({ "max_dispatches_per_day": 3 })).expect("部分字段应接受");
    assert_eq!(
        partial,
        super::BudgetConfig {
            max_dispatches_per_day: 3,
            ..super::BudgetConfig::default()
        }
    );
    // 0 表示该维度不限。
    assert!(parse_budget(&json!({ "max_dispatches_per_day": 0, "hard_cost_cents": 0 })).is_ok());
}

#[test]
fn budget_rejects_inverted_thresholds_and_oversized_dispatch_cap() {
    let err = parse_budget(&json!({
        "soft_cost_cents": 600,
        "hard_cost_cents": 500,
    }))
    .unwrap_err();
    assert_eq!(err.0, axum::http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("soft_cost_cents"), "{err:?}");

    let err = parse_budget(&json!({
        "soft_minutes": 300,
        "hard_minutes": 120,
    }))
    .unwrap_err();
    assert!(err.1.contains("soft_minutes"), "{err:?}");

    let err = parse_budget(&json!({ "max_dispatches_per_day": 201 })).unwrap_err();
    assert!(err.1.contains("max_dispatches_per_day"), "{err:?}");

    // 类型不符 / 负数一律 400（非负由字段类型保证）。
    assert!(parse_budget(&json!({ "soft_cost_cents": -1 })).is_err());
    assert!(parse_budget(&json!({ "soft_cost_cents": "很多" })).is_err());
    // 硬阈值 0（不限）时允许软阈值独立生效。
    assert!(parse_budget(&json!({ "soft_cost_cents": 600, "hard_cost_cents": 0 })).is_ok());
}
