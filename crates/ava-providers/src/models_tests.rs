//! `models` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn extract_tokens_reads_vllm_max_model_len() {
    // vLLM / OpenAI 兼容引擎形态：顶层 max_model_len 数字真值（总窗口）。
    let entry = json!({ "id": "Qwen3.8-27B", "max_model_len": 256_000 });
    let (cw, it, ot) = extract_tokens(&entry);
    assert_eq!(cw, Some(256_000));
    assert_eq!(it, None);
    assert_eq!(ot, None);
}

#[test]
fn per_1k_token_prices_extracts_input_and_output() {
    // 阿里云形态：kind 自带 1k 语义。
    let prices = vec![
        ModelPrice { kind: Some("input_tokens_1k".into()), price: Some(0.002), ..Default::default() },
        ModelPrice { kind: Some("output_tokens_1k".into()), price: Some(0.006), ..Default::default() },
    ];
    assert_eq!(per_1k_token_prices(&prices), Some((0.002, 0.006)));
}

#[test]
fn per_1k_token_prices_accepts_unit_annotated_entries() {
    // unit 显式标注「每千Token」而 kind 不含 1k。
    let prices = vec![
        ModelPrice { kind: Some("input".into()), price: Some(0.01), unit: Some("每千Token".into()), ..Default::default() },
        ModelPrice { kind: Some("output".into()), price: Some(0.03), unit: Some("每千Token".into()), ..Default::default() },
    ];
    assert_eq!(per_1k_token_prices(&prices), Some((0.01, 0.03)));
}

#[test]
fn per_1k_token_prices_rejects_non_token_pricing() {
    // 按张计价（生图）或单侧缺失：无法解释为按千 Token 计价 → None。
    let per_image = vec![ModelPrice { kind: Some("input".into()), price: Some(0.2), unit: Some("每张".into()), ..Default::default() }];
    assert_eq!(per_1k_token_prices(&per_image), None);
    let input_only = vec![ModelPrice { kind: Some("input_tokens_1k".into()), price: Some(0.002), ..Default::default() }];
    assert_eq!(per_1k_token_prices(&input_only), None);
    assert_eq!(per_1k_token_prices(&[]), None);
}

#[test]
fn build_entry_flat_single_row() {
    let entry = json!({
        "model": "qwen-image-3.0",
        "name": "Qwen-Image-3.0",
        "capabilities": ["IG"],
    });
    let e = build_entry("aliyun", "qwen-image-3.0", "Qwen-Image-3.0",
        ModelKind::ImageGeneration, &entry, None);
    // 一行一模型：id = {provider_id}:{model_id}，无 task_types 展开。
    assert_eq!(e.id, "aliyun:qwen-image-3.0");
    assert_eq!(e.provider_id, "aliyun");
    assert_eq!(e.model_id, "qwen-image-3.0");
    assert_eq!(e.kind, ModelKind::ImageGeneration);
    assert!(e.raw.is_some());
    // 能力壳随主分类填充；模态按 kind 默认（无网关字段时为空）。
    let caps = e.to_capabilities();
    assert_eq!(caps.kind, Some(ModelKind::ImageGeneration));
    assert!(!caps.tools);
    assert!(e.input_modalities.is_empty());
    assert!(e.output_modalities.is_empty());
}

#[test]
fn build_entry_carries_gateway_capabilities_and_modalities() {
    let entry = json!({
        "id": "Qwen/Qwen3.5-122B-A10B",
        "model_type": "vision",
        "modality_tags": ["image", "text"],
        "config": { "support_tool_calling": true },
        "architecture": { "input_modalities": ["text", "image"], "output_modalities": ["text"] }
    });
    let e = build_entry("qwen", "Qwen/Qwen3.5-122B-A10B", "Qwen3.5-122B",
        ModelKind::Chat, &entry, None);
    let caps = e.to_capabilities();
    assert!(caps.tools && caps.vision && caps.parallel_tool_calls);
    assert_eq!(e.input_modalities, vec!["text".to_string(), "image".to_string()]);
    assert_eq!(e.output_modalities, vec!["text".to_string()]);
    assert_eq!(caps.family, Some(crate::capabilities::ModelFamily::Qwen));
}

#[test]
fn to_capabilities_falls_back_to_static() {
    // 无显式能力 → 回退静态启发式 + 条目元数据。
    let entry = json!({ "id": "deepseek-chat" });
    let e = build_entry("deepseek", "deepseek-chat", "DeepSeek Chat",
        ModelKind::Chat, &entry, None);
    let caps = e.to_capabilities();
    assert!(caps.tools && caps.parallel_tool_calls && !caps.vision);
    assert_eq!(caps.kind, Some(ModelKind::Chat));
    assert_eq!(caps.family, Some(crate::capabilities::ModelFamily::Deepseek4));
}

#[test]
fn build_entry_dashscope_tokens_and_prices() {
    let entry = json!({
        "model": "qwen-turbo",
        "model_info": {
            "context_window": 128_000,
            "max_input_tokens": 128_000,
            "max_output_tokens": 32_000,
        },
        "prices": [{
            "range_name": "Default",
            "prices": [
                { "type": "input_tokens_1k", "price": "0.0003", "price_unit": "per_1k_tokens", "price_name": "输入" },
                { "type": "output_tokens_1k", "price": "0.0006", "price_unit": "per_1k_tokens", "price_name": "输出" }
            ]
        }]
    });
    let e = build_entry("aliyun", "qwen-turbo", "Qwen Turbo",
        ModelKind::Chat, &entry, None);
    assert_eq!(e.context_window, Some(128_000));
    assert_eq!(e.input_tokens, Some(128_000));
    assert_eq!(e.output_tokens, Some(32_000));
    assert_eq!(e.prices.len(), 2);
    assert_eq!(e.prices[0].range.as_deref(), Some("Default"));
    assert_eq!(e.prices[0].price_text.as_deref(), Some("0.0003"));
}

#[test]
fn derive_kind_aliyun_capabilities() {
    let entry = json!({ "capabilities": ["VG"] });
    assert_eq!(derive_kind("wan2.6-i2v-flash", &entry), ModelKind::VideoGeneration);
    let entry = json!({ "capabilities": ["IG"] });
    assert_eq!(derive_kind("qwen-image-3.0", &entry), ModelKind::ImageGeneration);
}

#[test]
fn derive_kind_falls_back_to_id_heuristic() {
    let entry = json!({ "id": "gpt-image-1" });
    assert_eq!(derive_kind("gpt-image-1", &entry), ModelKind::ImageGeneration);
    let entry = json!({ "id": "deepseek-chat" });
    assert_eq!(derive_kind("deepseek-chat", &entry), ModelKind::Chat);
}
