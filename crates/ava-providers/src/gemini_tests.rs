//! gemini 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::parse_gemini_model;
use crate::models::ModelKind;

#[test]
fn parse_keeps_generate_content_entry_with_prefix_stripped() {
    let entry = json!({
        "name": "models/gemini-2.5-flash",
        "displayName": "Gemini 2.5 Flash",
        "description": "Fast and versatile model",
        "inputTokenLimit": 1_048_576,
        "outputTokenLimit": 65_536,
        "supportedGenerationMethods": ["generateContent", "countTokens"],
    });
    let parsed = parse_gemini_model("gemini", &entry).expect("generateContent 条目应保留");
    assert_eq!(parsed.provider_id, "gemini");
    assert_eq!(parsed.model_id, "gemini-2.5-flash");
    assert_eq!(parsed.name, "Gemini 2.5 Flash");
    assert_eq!(parsed.kind, ModelKind::Chat);
    assert_eq!(parsed.context_window, Some(1_048_576));
}

#[test]
fn parse_filters_non_chat_generation_methods() {
    let embedding = json!({
        "name": "models/gemini-embedding-001",
        "displayName": "Gemini Embedding",
        "supportedGenerationMethods": ["embedContent"],
    });
    assert!(parse_gemini_model("gemini", &embedding).is_none());
    // 仅 countTokens 的条目也不保留。
    let count_only = json!({
        "name": "models/gemini-2.5-flash-counttokens",
        "supportedGenerationMethods": ["countTokens"],
    });
    assert!(parse_gemini_model("gemini", &count_only).is_none());
}

#[test]
fn parse_keeps_entry_without_methods_list() {
    // supportedGenerationMethods 缺失时不做过滤（保守保留，鉴权侧兜底）。
    let entry = json!({ "name": "models/gemini-x", "displayName": "Gemini X" });
    let parsed = parse_gemini_model("gemini", &entry).expect("无方法列表条目应保留");
    assert_eq!(parsed.model_id, "gemini-x");
}

#[test]
fn parse_falls_back_to_model_id_when_display_name_missing() {
    let entry = json!({ "name": "models/gemini-2.5-pro" });
    let parsed = parse_gemini_model("gemini", &entry).expect("条目应保留");
    assert_eq!(parsed.name, "gemini-2.5-pro");
}

#[test]
fn parse_rejects_missing_name() {
    assert!(parse_gemini_model("gemini", &json!({ "displayName": "no name" })).is_none());
}
