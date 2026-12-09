//! volcengine 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::{kind_for_domain, map_task_types, normalize_entry, parse_ark_model};
use crate::models::ModelKind;

#[test]
fn kind_for_domain_maps_all_ark_domains() {
    assert_eq!(kind_for_domain("LLM"), ModelKind::Chat);
    assert_eq!(kind_for_domain("VLM"), ModelKind::Chat);
    assert_eq!(kind_for_domain("Router"), ModelKind::Chat);
    assert_eq!(kind_for_domain("ImageGeneration"), ModelKind::ImageGeneration);
    assert_eq!(kind_for_domain("VideoGeneration"), ModelKind::VideoGeneration);
    assert_eq!(kind_for_domain("3DGeneration"), ModelKind::ThreeDGeneration);
    assert_eq!(kind_for_domain("Embedding"), ModelKind::Embedding);
    assert_eq!(kind_for_domain("Tts"), ModelKind::Tts);
    assert_eq!(kind_for_domain("Asr"), ModelKind::Asr);
    // 未知 domain 回退 Chat。
    assert_eq!(kind_for_domain("SomethingNew"), ModelKind::Chat);
}

#[test]
fn map_task_types_covers_seedream_and_seedance() {
    // seedream 5.5：文生图 + 图生图。
    assert_eq!(
        map_task_types(&["text_to_image", "image_to_image"]),
        vec!["text_to_image", "text_image_to_image"]
    );
    // seedance 2.x：多模态生视频 + 视频编辑 + 续写（去重后归三类）。
    assert_eq!(
        map_task_types(&["multimodal_to_video", "video_editing", "video_extension"]),
        vec!["text_image_to_video", "video_edit"]
    );
    // seedance 1.0：文生视频 + 图生视频。
    assert_eq!(
        map_task_types(&["text_to_video", "image_to_video"]),
        vec!["text_to_video", "text_image_to_video"]
    );
    // VLM 附带语音理解。
    assert_eq!(map_task_types(&["speech_to_text"]), vec!["speech_to_text"]);
}

#[test]
fn map_task_types_ignores_chat_and_embedding_tasks() {
    assert!(map_task_types(&["text_generation", "visual_question_answering"]).is_empty());
    assert!(map_task_types(&["image_embedding", "text_embedding"]).is_empty());
    // 3D 暂无对应创作任务类型。
    assert!(map_task_types(&["image_to_3D"]).is_empty());
    assert!(map_task_types(&[]).is_empty());
}

#[test]
fn normalize_entry_flattens_ark_fields() {
    let ark = json!({
        "id": "doubao-seedream-5-5-261028",
        "name": "doubao-seedream-5-5",
        "domain": "ImageGeneration",
        "task_type": ["text_to_image", "image_to_image"],
        "modalities": {
            "input_modalities": ["text", "image"],
            "output_modalities": ["image"]
        },
        "features": { "tools": { "function_calling": true } },
        "token_limits": {
            "context_window": 4096,
            "max_input_token_length": 4096,
            "max_output_token_length": 4096
        }
    });
    let normalized = normalize_entry(&ark);
    // domain → IG 标签。
    assert_eq!(normalized["capabilities"], json!(["IG"]));
    // 模态大写化（对齐 DashScope 口径）。
    assert_eq!(
        normalized["inference_metadata"]["request_modality"],
        json!(["Text", "Image"])
    );
    assert_eq!(
        normalized["inference_metadata"]["response_modality"],
        json!(["Image"])
    );
    // token_limits → model_info。
    assert_eq!(normalized["model_info"]["context_window"], json!(4096));
    assert_eq!(normalized["model_info"]["max_input_tokens"], json!(4096));
}

#[test]
fn normalize_entry_maps_vlm_features_to_dashscope_style() {
    let ark = json!({
        "id": "doubao-seed-2-0-mini-260828",
        "name": "doubao-seed-2-0-mini",
        "domain": "VLM",
        "modalities": {
            "input_modalities": ["text", "image", "video"],
            "output_modalities": ["text"]
        },
        "features": {
            "tools": { "function_calling": true, "parallel_function_calls": true },
            "structured_outputs": { "json_object": true }
        },
        "token_limits": { "context_window": 270000 }
    });
    let normalized = normalize_entry(&ark);
    // VLM 含图像输入 → VU 标签。
    assert_eq!(normalized["capabilities"], json!(["VU"]));
    // 嵌套 features → DashScope 字符串数组。
    assert_eq!(
        normalized["features"],
        json!(["function-calling", "structured-outputs"])
    );
}

#[test]
fn parse_ark_model_seedream_image_generation() {
    let ark = json!({
        "id": "doubao-seedream-5-5-261028",
        "name": "doubao-seedream-5-5",
        "domain": "ImageGeneration",
        "task_type": ["text_to_image", "image_to_image"],
        "modalities": {
            "input_modalities": ["text", "image"],
            "output_modalities": ["image"]
        },
        "token_limits": {
            "context_window": 4096,
            "max_input_token_length": 4096,
            "max_output_token_length": 4096
        }
    });
    let model = parse_ark_model("volcengine", &ark).expect("seedream 应解析成功");
    assert_eq!(model.id, "volcengine:doubao-seedream-5-5-261028");
    assert_eq!(model.provider_id, "volcengine");
    assert_eq!(model.model_id, "doubao-seedream-5-5-261028");
    assert_eq!(model.name, "doubao-seedream-5-5");
    assert_eq!(model.kind, ModelKind::ImageGeneration);
    // Ark 原生 task_type 是唯一信源，覆盖共享派生。
    assert_eq!(model.task_abilities, vec!["text_to_image", "text_image_to_image"]);
    assert_eq!(model.context_window, Some(4096));
}

#[test]
fn parse_ark_model_vlm_chat_with_vision_and_speech() {
    let ark = json!({
        "id": "doubao-seed-2-0-mini-260828",
        "name": "doubao-seed-2-0-mini",
        "domain": "VLM",
        "task_type": ["text_generation", "visual_question_answering", "speech_to_text"],
        "modalities": {
            "input_modalities": ["text", "image", "video"],
            "output_modalities": ["text"]
        },
        "features": { "tools": { "function_calling": true } },
        "token_limits": { "context_window": 270000, "max_output_token_length": 32768 }
    });
    let model = parse_ark_model("volcengine", &ark).expect("VLM 应解析成功");
    assert_eq!(model.kind, ModelKind::Chat);
    // vision 事实落位（VU 标签）。
    let caps = model.to_capabilities();
    assert!(caps.vision);
    assert!(caps.tools);
    // 聊天任务忽略，语音理解进创作列表。
    assert_eq!(model.task_abilities, vec!["speech_to_text"]);
}

#[test]
fn parse_ark_model_video_and_3d() {
    // seedance 2.x：视频创作能力。
    let seedance = json!({
        "id": "doubao-seedance-2-0-260928",
        "name": "doubao-seedance-2-0",
        "domain": "VideoGeneration",
        "task_type": ["multimodal_to_video", "video_editing", "video_extension"],
        "modalities": {
            "input_modalities": ["text", "image", "video", "audio"],
            "output_modalities": ["video"]
        }
    });
    let model = parse_ark_model("volcengine", &seedance).expect("seedance 应解析成功");
    assert_eq!(model.kind, ModelKind::VideoGeneration);
    assert_eq!(
        model.task_abilities,
        vec!["text_image_to_video", "video_edit"]
    );

    // seed3d：3D 域暂无创作任务类型，task_abilities 为空（保留在模型引擎页）。
    let seed3d = json!({
        "id": "doubao-seed3d-2-0-261015",
        "name": "doubao-seed3d-2-0",
        "domain": "3DGeneration",
        "task_type": ["image_to_3D"],
        "modalities": {
            "input_modalities": ["image"],
            "output_modalities": ["3d_asset"]
        }
    });
    let model = parse_ark_model("volcengine", &seed3d).expect("seed3d 应解析成功");
    assert_eq!(model.kind, ModelKind::ThreeDGeneration);
    assert!(model.task_abilities.is_empty());
}

#[test]
fn parse_ark_model_missing_id_returns_none() {
    assert!(parse_ark_model("volcengine", &json!({"name": "no-id"})).is_none());
}

#[test]
fn parse_ark_model_empty_domain_derives_kind_from_model_id() {
    // 旧条目无 domain 字段：embedding 系列按名称派生为向量化。
    let legacy = json!({
        "id": "doubao-embedding-vision-250615",
        "name": "doubao-embedding-vision"
    });
    let model = parse_ark_model("volcengine", &legacy).expect("旧 embedding 条目应解析成功");
    assert_eq!(model.kind, ModelKind::Embedding);

    let rerank = json!({ "id": "doubao-rerank-241015", "name": "doubao-rerank" });
    let model = parse_ark_model("volcengine", &rerank).expect("旧 rerank 条目应解析成功");
    assert_eq!(model.kind, ModelKind::Reranker);

    // 无 domain 且名称无关键词 → 回退 Chat。
    let plain = json!({ "id": "doubao-legacy-chat", "name": "doubao-legacy-chat" });
    let model = parse_ark_model("volcengine", &plain).expect("旧对话条目应解析成功");
    assert_eq!(model.kind, ModelKind::Chat);

    // 显式 domain 优先于名称派生（即使名称含 embedding）。
    let with_domain = json!({
        "id": "doubao-embedding-future",
        "name": "doubao-embedding-future",
        "domain": "LLM"
    });
    let model = parse_ark_model("volcengine", &with_domain).expect("带 domain 条目应解析成功");
    assert_eq!(model.kind, ModelKind::Chat);
}
