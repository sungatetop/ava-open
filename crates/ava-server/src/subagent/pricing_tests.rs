//! `pricing` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_providers::models::{build_entry, ModelKind};
use serde_json::json;

/// 构造一条 models 表记录（entry 由调用方定制，承载单价）。
fn priced_record(
    provider: &str,
    model: &str,
    entry: ava_providers::ModelEntry,
) -> crate::providers::ModelRecord {
    crate::providers::ModelRecord {
        id: format!("{provider}:{model}"),
        provider_name: provider.to_string(),
        model_id: model.to_string(),
        display_name: model.to_string(),
        base_url: None,
        protocol: None,
        kind: "chat".into(),
        entry,
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

/// 带「每千 Token」单价的 models 表索引（input $0.002 / output $0.006）。
fn router_with_prices() -> ProviderRouter {
    let raw = json!({
        "prices": [{
            "range_name": "Default",
            "prices": [
                { "type": "input_tokens_1k", "price": "0.002", "price_unit": "每千Token" },
                { "type": "output_tokens_1k", "price": "0.006", "price_unit": "每千Token" }
            ]
        }]
    });
    let entry = build_entry("prov-a", "model-a", "model-a", ModelKind::Chat, &raw, None);
    let mut router = ProviderRouter::new();
    let rows = vec![crate::providers::ProviderRow {
        name: "prov-a".into(),
        display_name: "prov-a".into(),
        base_url: "http://localhost/v1".into(),
        protocol: None,
        builtin: false,
    }];
    router.rebuild_models_index(
        "test",
        &[priced_record("prov-a", "model-a", entry)],
        &rows,
        |_, _| None,
    );
    router
}

#[test]
fn cost_computed_from_priced_model_entry() {
    let router = router_with_prices();
    // 1M input + 0.5M output：1000 * 0.002 + 500 * 0.006 = 5.0。
    let cost = cost_usd_for(&router, "prov-a:model-a", 1_000_000, 500_000);
    assert!((cost - 5.0).abs() < 1e-9, "cost: {cost}");
}

#[test]
fn bare_model_name_and_id_both_match() {
    let router = router_with_prices();
    let by_id = cost_usd_for(&router, "prov-a:model-a", 1000, 1000);
    let by_bare = cost_usd_for(&router, "model-a", 1000, 1000);
    assert_eq!(by_id, by_bare);
    assert!((by_id - 0.008).abs() < 1e-9, "cost: {by_id}");
}

#[test]
fn unknown_model_or_uninterpretable_prices_yield_zero() {
    let router = router_with_prices();
    assert_eq!(cost_usd_for(&router, "prov-a:nope", 1000, 1000), 0.0);

    // 无价格条目的模型：0.0（不猜测）。
    let entry = build_entry(
        "prov-b",
        "model-b",
        "model-b",
        ModelKind::Chat,
        &json!({}),
        None,
    );
    let mut router = router_with_prices();
    let rows = vec![crate::providers::ProviderRow {
        name: "prov-b".into(),
        display_name: "prov-b".into(),
        base_url: "http://localhost/v1".into(),
        protocol: None,
        builtin: false,
    }];
    router.rebuild_models_index(
        "test",
        &[priced_record("prov-b", "model-b", entry)],
        &rows,
        |_, _| None,
    );
    assert_eq!(cost_usd_for(&router, "prov-b:model-b", 1000, 1000), 0.0);
}
