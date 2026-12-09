//! `capabilities` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::models::ModelEntry;

fn bare_entry(id: &str, kind: ModelKind, capabilities: Option<ModelCapabilities>) -> ModelEntry {
    let (provider, model_id) = id.split_once(':').unwrap_or(("test", id));
    ModelEntry {
        id: id.to_string(),
        provider_id: provider.to_string(),
        model_id: model_id.to_string(),
        name: model_id.to_string(),
        kind,
        status: "active".to_string(),
        description: None,
        context_window: None,
        input_tokens: None,
        output_tokens: None,
        prices: Vec::new(),
        raw: None,
        capabilities,
        input_modalities: Vec::new(),
        output_modalities: Vec::new(),
        features: Vec::new(),
        tags: Vec::new(),
        task_abilities: Vec::new(),
        vendor_tag: None,
        inference_provider: None,
        published_at: None,
    }
}

#[test]
fn stream_usage_defaults_true_for_missing_field() {
    // 条目缺 stream_usage 字段（旧 user.db 数据 / sync 自动发现）→ 缺省 true，
    // usage 末端帧锚点行为不变；显式 false 仅用户配置可写入。
    let caps: ModelCapabilities = serde_json::from_str(
        r#"{"tools": true, "vision": false, "pdf": false, "parallel_tool_calls": true, "streaming": true}"#,
    )
    .unwrap();
    assert!(caps.stream_usage);
    let caps: ModelCapabilities = serde_json::from_str(
        r#"{"tools": true, "vision": false, "pdf": false, "parallel_tool_calls": true, "streaming": true, "stream_usage": false}"#,
    )
    .unwrap();
    assert!(!caps.stream_usage);
    // Default::default() 同样缺省 true（手写 Default，非 derive false）。
    assert!(ModelCapabilities::default().stream_usage);
    // 专用壳缺省 true。
    assert!(ModelCapabilities::embedding().stream_usage);
}

#[test]
fn partial_object_deserializes_with_false_defaults() {
    // 线契约：POST/PATCH /v1/models 的 capabilities 允许部分对象——前端
    // 「高级配置」只提交用户改过的字段（如仅 context_window_input / vision）。
    // 五个 bool 缺失 → serde default false（曾因缺 tools 触发 axum 422）。
    let caps: ModelCapabilities =
        serde_json::from_value(serde_json::json!({ "context_window_input": 131_072 })).unwrap();
    assert!(!caps.tools);
    assert!(!caps.vision);
    assert!(!caps.pdf);
    assert!(!caps.parallel_tool_calls);
    assert!(!caps.streaming);
    assert!(caps.stream_usage);
    assert_eq!(caps.context_window_input, Some(131_072));

    let caps: ModelCapabilities =
        serde_json::from_value(serde_json::json!({ "vision": true, "reasoning_effort": "high" })).unwrap();
    assert!(caps.vision);
    assert!(!caps.tools);
    assert_eq!(caps.reasoning_effort, Some(ReasoningEffort::High));
}

#[test]
fn effective_for_prefers_explicit_capabilities() {
    // 档 1：条目显式能力优先（启发式会判 vision=true 的 gpt-4o，显式给 false）。
    let mut caps = ModelCapabilities::new(true, false, false, true, true);
    caps.kind = Some(ModelKind::Embedding);
    let entry = bare_entry("openai:gpt-4o", ModelKind::Chat, Some(caps));
    let eff = effective_for(&entry);
    assert!(!eff.vision);
    assert!(eff.tools && eff.parallel_tool_calls);
    // 档 2：kind 派生——主分类以条目 kind 收敛，条目 capabilities.kind 被覆盖。
    assert_eq!(eff.kind, Some(ModelKind::Chat));
    // 系列不推断：显式 capabilities 未给 family 则留空。
    assert_eq!(eff.family, None);
}

#[test]
fn effective_for_kind_wins_over_entry_metadata() {
    // 档 2：kind 派生层对无显式 capabilities 的条目同样收敛条目 kind。
    let entry = bare_entry("local:mystery", ModelKind::Reranker, None);
    assert_eq!(effective_for(&entry).kind, Some(ModelKind::Reranker));
}

#[test]
fn effective_for_static_heuristic_fallback() {
    // 档 3：无显式 capabilities → 静态启发式补齐能力面与系列。
    let entry = bare_entry("deepseek:deepseek-chat", ModelKind::Chat, None);
    let eff = effective_for(&entry);
    assert!(eff.tools && eff.parallel_tool_calls && !eff.vision);
    assert_eq!(eff.family, Some(ModelFamily::Deepseek4));
    // 与 capabilities_for 直接判定一致（单源对照）。
    let direct = capabilities_for("deepseek:deepseek-chat");
    assert_eq!((eff.tools, eff.vision), (direct.tools, direct.vision));
}

#[test]
fn effective_for_entry_metadata_windows() {
    // 条目元数据窗口回填：capabilities 未给窗口时取条目 context_window/output_tokens。
    let mut entry = bare_entry("local:m1", ModelKind::Chat, Some(ModelCapabilities::default()));
    entry.context_window = Some(123_456);
    entry.output_tokens = Some(4_096);
    let eff = effective_for(&entry);
    assert_eq!(eff.context_window_input, Some(123_456));
    assert_eq!(eff.context_window_output, Some(4_096));
}

#[test]
fn claude_full() {
    let c = capabilities_for("claude-sonnet-4-6");
    assert!(c.tools && c.vision && c.pdf && c.parallel_tool_calls);
}

#[test]
fn deepseek_compat() {
    let c = capabilities_for("deepseek-chat");
    assert!(c.tools && c.parallel_tool_calls && !c.vision);
}

#[test]
fn gpt_full() {
    let c = capabilities_for("gpt-4o");
    assert!(c.vision && c.pdf);
}

#[test]
fn o1_reasoning() {
    let c = capabilities_for("o3-mini");
    assert!(!c.parallel_tool_calls);
}

#[test]
fn unknown_conservative() {
    let c = capabilities_for("some-random-model");
    assert!(!c.parallel_tool_calls);
}

#[test]
fn matrix_exact_vision() {
    let c = capabilities_for("anthropic:claude-sonnet-4-6");
    assert!(c.tools && c.vision && c.pdf && c.parallel_tool_calls);
}

#[test]
fn matrix_exact_compat() {
    let c = capabilities_for("deepseek:deepseek-v4-flash");
    assert!(c.tools && c.parallel_tool_calls && !c.vision && !c.pdf);
}

#[test]
fn matrix_miss_falls_back_to_heuristic() {
    // 不在 MATRIX 但命中启发式前缀。
    let c = capabilities_for("deepseek:deepseek-chat-custom");
    assert!(c.tools && c.parallel_tool_calls && !c.vision);
}

#[test]
fn qwen35_vision() {
    // Qwen 3.5 系列支持视觉（实测 48/v1 的 Qwen3.5-122B-A10B 可读图）。
    let c = capabilities_for("qwen:Qwen/Qwen3.5-122B-A10B");
    assert!(c.tools && c.vision && c.parallel_tool_calls);
}

#[test]
fn context_windows_exact_match() {
    let (input, output) = context_windows_for("anthropic:claude-sonnet-4-6");
    assert_eq!(input, 200_000);
    assert_eq!(output, 8_192);
}

#[test]
fn context_windows_bare_name_fallback() {
    let (input, output) = context_windows_for("claude-sonnet-4-6");
    assert_eq!(input, 200_000);
    assert_eq!(output, 8_192);
}

#[test]
fn context_windows_unknown_uses_defaults() {
    let (input, output) = context_windows_for("some-random-model");
    assert_eq!(input, DEFAULT_CONTEXT_WINDOW_INPUT);
    assert_eq!(output, DEFAULT_CONTEXT_WINDOW_OUTPUT);
}

#[test]
fn family_inferred_from_prefix() {
    assert_eq!(capabilities_for("gpt-5.5").family, Some(ModelFamily::Gpt5));
    assert_eq!(capabilities_for("claude-sonnet-4-6").family, Some(ModelFamily::Claude));
    assert_eq!(capabilities_for("gemini-3.6-flash").family, Some(ModelFamily::Gemini3));
    assert_eq!(capabilities_for("deepseek-chat").family, Some(ModelFamily::Deepseek4));
    assert_eq!(capabilities_for("glm-5.2").family, Some(ModelFamily::Glm));
    assert_eq!(capabilities_for("kimi-k2.6").family, Some(ModelFamily::Kimi));
    assert_eq!(capabilities_for("MiniMax-M2.5").family, Some(ModelFamily::MiniMax));
    assert_eq!(capabilities_for("qwen3-max").family, Some(ModelFamily::Qwen));
    assert_eq!(capabilities_for("grok-4.3").family, Some(ModelFamily::Grok));
    assert_eq!(capabilities_for("mistral-large-latest").family, Some(ModelFamily::Mistral));
    assert_eq!(capabilities_for("some-random-model").family, None);
}

// —— parse_remote_model_entry：网关 `/models` 条目解析（原 openai_compat::tests 迁过来）。
use serde_json::json;

#[test]
fn remote_parse_48v1_vision_entry() {
    let entry = json!({
        "id": "Qwen/Qwen3.6-35B-A3B",
        "model_type": "vision",
        "modality_tags": ["image", "text"],
        "config": { "support_tool_calling": true }
    });
    let (_, caps) = parse_remote_model_entry("Qwen/Qwen3.6-35B-A3B", &entry);
    assert!(caps.vision && caps.tools && caps.parallel_tool_calls);
}

#[test]
fn remote_parse_48v1_text_entry() {
    let entry = json!({
        "id": "DeepSeek-V4-Flash-0731",
        "model_type": "chat",
        "modality_tags": ["text"],
        "config": { "support_tool_calling": true }
    });
    let (_, caps) = parse_remote_model_entry("DeepSeek-V4-Flash-0731", &entry);
    assert!(!caps.vision && caps.tools);
}

#[test]
fn remote_parse_kimi_supports_image() {
    let entry = json!({ "id": "kimi-k2.5", "supports_image_in": true });
    let (_, caps) = parse_remote_model_entry("kimi-k2.5", &entry);
    assert!(caps.vision);
}

#[test]
fn remote_parse_openrouter_architecture() {
    let entry = json!({
        "id": "deepseek/deepseek-v4-flash-vision-exp",
        "architecture": { "input_modalities": ["text", "image"] }
    });
    let (_, caps) = parse_remote_model_entry("deepseek/deepseek-v4-flash-vision-exp", &entry);
    assert!(caps.vision);
}

#[test]
fn remote_parse_default_no_capability_fields() {
    let entry = json!({ "id": "deepseek-v4-flash", "owned_by": "deepseek" });
    let (_, caps) = parse_remote_model_entry("deepseek-v4-flash", &entry);
    assert!(caps.tools && !caps.vision);
}

#[test]
fn remote_kind_chat_by_type() {
    let entry = json!({ "id": "Qwen/Qwen3.5-122B-A10B", "model_type": "chat" });
    let (kind, _) = parse_remote_model_entry("Qwen/Qwen3.5-122B-A10B", &entry);
    assert_eq!(kind, ModelKind::Chat);
}

#[test]
fn remote_kind_embedding_by_type() {
    let entry = json!({ "id": "text-embedding-v3", "model_type": "embedding" });
    let (kind, _) = parse_remote_model_entry("text-embedding-v3", &entry);
    assert_eq!(kind, ModelKind::Embedding);
}

#[test]
fn remote_kind_rerank_by_name() {
    let entry = json!({ "id": "bge-reranker-v2-m3" });
    let (kind, _) = parse_remote_model_entry("bge-reranker-v2-m3", &entry);
    assert_eq!(kind, ModelKind::Reranker);
}

#[test]
fn remote_kind_embedding_by_name() {
    let entry = json!({ "id": "text-embedding-3-small" });
    let (kind, _) = parse_remote_model_entry("text-embedding-3-small", &entry);
    assert_eq!(kind, ModelKind::Embedding);
}

#[test]
fn remote_kind_defaults_chat() {
    let entry = json!({ "id": "some-llm-model" });
    let (kind, _) = parse_remote_model_entry("some-llm-model", &entry);
    assert_eq!(kind, ModelKind::Chat);
}

#[test]
fn remote_kind_vision_vl_still_chat() {
    // 细分 "Vision" 品类统一落到 Chat 主品类 + vision=true（视觉是输入模态，不独立）。
    let entry = json!({ "id": "qwen-vl-max" });
    let (kind, caps) = parse_remote_model_entry("qwen-vl-max", &entry);
    assert_eq!(kind, ModelKind::Chat);
    assert!(caps.vision);
}

#[test]
fn remote_kind_image_generation() {
    // Flux / DALL-E 独立 / wan-image → ImageGeneration；qwen-image-* 是视觉理解模型→Chat+vision。
    let (ka, _) = parse_remote_model_entry("FLUX.1-dev", &json!({ "id": "FLUX.1-dev" }));
    assert_eq!(ka, ModelKind::ImageGeneration);
    let (kb, _) = parse_remote_model_entry("dall-e-3", &json!({ "id": "dall-e-3" }));
    assert_eq!(kb, ModelKind::ImageGeneration);
    let (kc, _) = parse_remote_model_entry("wan2.1-image", &json!({ "id": "wan2.1-image" }));
    assert_eq!(kc, ModelKind::ImageGeneration);
    let (kd, capsd) = parse_remote_model_entry(
        "qwen-image-3.0-pro",
        &json!({ "id": "qwen-image-3.0-pro", "owned_by": "system" }),
    );
    assert_eq!(kd, ModelKind::Chat);
    assert!(capsd.vision);
}

#[test]
fn remote_kind_asr() {
    let entry = json!({ "id": "qwen3-asr-flash" });
    let (kind, _) = parse_remote_model_entry("qwen3-asr-flash", &entry);
    assert_eq!(kind, ModelKind::Asr);
}

#[test]
fn remote_kind_tts() {
    let entry = json!({ "id": "qwen3-tts-flash" });
    let (kind, _) = parse_remote_model_entry("qwen3-tts-flash", &entry);
    assert_eq!(kind, ModelKind::Tts);
}

#[test]
fn remote_kind_audio_generation_music() {
    // 音乐生成 → MusicGeneration；whisper / ASR → Asr（不要混淆）。
    let entry = json!({ "id": "facebook/musicgen-small" });
    let (kind, _) = parse_remote_model_entry("facebook/musicgen-small", &entry);
    assert_eq!(kind, ModelKind::MusicGeneration);
    let whisper = json!({ "id": "whisper-large-v3" });
    let (kind2, _) = parse_remote_model_entry("whisper-large-v3", &whisper);
    assert_eq!(kind2, ModelKind::Asr);
}

#[test]
fn remote_kind_video() {
    let entry = json!({ "id": "wan2.1-video" });
    let (kind, _) = parse_remote_model_entry("wan2.1-video", &entry);
    assert_eq!(kind, ModelKind::VideoGeneration);
}

#[test]
fn remote_aliyun_ocr_vision_by_name() {
    let entry = json!({ "id": "qwen3.5-ocr", "owned_by": "system" });
    let (_, caps) = parse_remote_model_entry("qwen3.5-ocr", &entry);
    assert!(caps.vision);
}

#[test]
fn remote_aliyun_text_not_vision() {
    let entry = json!({ "id": "qwen3.8-max", "owned_by": "system" });
    let (_, caps) = parse_remote_model_entry("qwen3.8-max", &entry);
    assert!(!caps.vision);
}

#[test]
fn remote_aliyun_audio_asr_not_vision() {
    let entry = json!({ "id": "qwen-audio-3.0-asr-flash", "owned_by": "system" });
    let (kind, caps) = parse_remote_model_entry("qwen-audio-3.0-asr-flash", &entry);
    assert_eq!(kind, ModelKind::Asr);
    assert!(!caps.vision);
}

// —— reasoning_efforts 探测预填（OpenRouter reasoning.supported_efforts 形态）。
// 「既有声明不被覆盖」由结构保证：探测仅作用于 fetch 预览的新鲜条目，
// 运行时一律读落盘 caps（用户显式配置为唯一权威）。

#[test]
fn probe_prefills_supported_efforts() {
    let entry = json!({
        "id": "deepseek/deepseek-v4-pro",
        "reasoning": { "supported_efforts": ["high", "medium", "low", "minimal"], "default_effort": "medium" },
    });
    let (_, caps) = parse_remote_model_entry("deepseek/deepseek-v4-pro", &entry);
    let expected: BTreeMap<ReasoningEffort, String> = [
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_string()))
    .collect();
    // minimal 与 low 并存时 minimal 忽略（low 近似）；整体相等断言。
    assert_eq!(caps.reasoning_efforts, Some(expected));
}

#[test]
fn probe_maps_minimal_to_low_when_low_absent() {
    let entry = json!({
        "id": "qwen3.8-27b",
        "reasoning": { "supported_efforts": ["xhigh", "minimal"] },
    });
    let (_, caps) = parse_remote_model_entry("qwen3.8-27b", &entry);
    let expected: BTreeMap<ReasoningEffort, String> = [
        (ReasoningEffort::Low, "minimal"),
        (ReasoningEffort::Xhigh, "xhigh"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_string()))
    .collect();
    assert_eq!(caps.reasoning_efforts, Some(expected));
}

#[test]
fn probe_without_reasoning_metadata_leaves_declaration_none() {
    let entry = json!({ "id": "qwen3.8-27b", "owned_by": "system" });
    let (_, caps) = parse_remote_model_entry("qwen3.8-27b", &entry);
    assert_eq!(caps.reasoning_efforts, None);
}

#[test]
fn probe_empty_supported_efforts_leaves_declaration_none() {
    let entry = json!({ "id": "m", "reasoning": { "supported_efforts": [] } });
    let (_, caps) = parse_remote_model_entry("m", &entry);
    assert_eq!(caps.reasoning_efforts, None);
}
