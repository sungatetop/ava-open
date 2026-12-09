//! anthropic 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::{parse_anthropic_model, AnthropicModelSource};
use crate::models::ModelKind;

#[test]
fn parse_maps_id_and_display_name() {
    let entry = json!({
        "id": "claude-sonnet-4-5",
        "display_name": "Claude Sonnet 4.5",
        "created_at": "2025-09-29T00:00:00Z",
    });
    let parsed = parse_anthropic_model("anthropic", &entry).expect("条目应保留");
    assert_eq!(parsed.provider_id, "anthropic");
    assert_eq!(parsed.model_id, "claude-sonnet-4-5");
    assert_eq!(parsed.name, "Claude Sonnet 4.5");
    assert_eq!(parsed.kind, ModelKind::Chat);
}

#[test]
fn parse_falls_back_to_id_when_display_name_missing() {
    let entry = json!({ "id": "claude-haiku-4-5" });
    let parsed = parse_anthropic_model("anthropic", &entry).expect("条目应保留");
    assert_eq!(parsed.name, "claude-haiku-4-5");
}

#[test]
fn parse_rejects_missing_id() {
    assert!(parse_anthropic_model("anthropic", &json!({ "display_name": "no id" })).is_none());
}

#[test]
fn models_url_strips_trailing_v1_once() {
    let source = AnthropicModelSource::new(
        "anthropic".into(),
        "https://api.anthropic.com/v1/".into(),
        None,
    );
    assert_eq!(source.models_url(), "https://api.anthropic.com/v1/models");

    let bare = AnthropicModelSource::new("x".into(), "https://api.anthropic.com".into(), None);
    assert_eq!(bare.models_url(), "https://api.anthropic.com/v1/models");
}
