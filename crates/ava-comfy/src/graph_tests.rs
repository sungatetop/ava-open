//! `graph` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

fn sample_graph() -> Value {
    json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "v1-5-pruned.safetensors"}},
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "pos", "clip": ["1", 1]}},
        "7": {"class_type": "CLIPTextEncode", "inputs": {"text": "neg", "clip": ["1", 1]}},
        "3": {"class_type": "EmptyLatentImage", "inputs": {"width": 512, "height": 512, "batch_size": 1}},
        "4": {"class_type": "KSampler", "inputs": {"seed": 42, "steps": 4, "cfg": 1.5, "sampler_name": "euler", "scheduler": "simple", "denoise": 1.0, "model": ["1", 0], "positive": ["2", 0], "negative": ["7", 0], "latent_image": ["3", 0]}},
        "5": {"class_type": "VAEDecode", "inputs": {"samples": ["4", 0], "vae": ["1", 2]}},
        "6": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["5", 0]}}
    })
}

#[test]
fn validate_accepts_api_graph() {
    assert!(validate_api_graph(&sample_graph()).is_ok());
}

#[test]
fn validate_rejects_ui_and_malformed() {
    assert!(validate_api_graph(&json!({"nodes": [], "links": []})).is_err());
    assert!(validate_api_graph(&json!([])).is_err());
    assert!(validate_api_graph(&json!({})).is_err());
    assert!(validate_api_graph(&json!({"1": {"inputs": {}}})).is_err());
}

#[test]
fn standard_params_follow_sampler_positive_reference() {
    let params = standard_params(&sample_graph());
    assert_eq!(
        params.prompt,
        Some(FieldAddress {
            node_id: "2".into(),
            field: "text".into()
        })
    );
    assert_eq!(params.images, Vec::<FieldAddress>::new());
    assert_eq!(params.video, None);
    assert_eq!(params.audio, None);
    assert_eq!(params.size_node.as_deref(), Some("3"));
    assert_eq!(
        params.seeds,
        vec![FieldAddress {
            node_id: "4".into(),
            field: "seed".into()
        }]
    );
}

#[test]
fn standard_params_fallback_single_text_encode() {
    let graph = json!({
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "only", "clip": ["1", 1]}},
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.prompt,
        Some(FieldAddress {
            node_id: "2".into(),
            field: "text".into()
        })
    );
}

#[test]
fn standard_params_ambiguous_prompt_not_recognized() {
    let graph = json!({
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "a"}},
        "3": {"class_type": "CLIPTextEncode", "inputs": {"text": "b"}}
    });
    assert_eq!(standard_params(&graph).prompt, None);
}

#[test]
fn standard_params_detects_load_image_and_noise_seed() {
    let graph = json!({
        "9": {"class_type": "LoadImage", "inputs": {"image": "x.png"}},
        "10": {"class_type": "KSamplerAdvanced", "inputs": {"noise_seed": 7}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.images,
        vec![FieldAddress {
            node_id: "9".into(),
            field: "image".into()
        }]
    );
    assert_eq!(
        params.seeds,
        vec![FieldAddress {
            node_id: "10".into(),
            field: "noise_seed".into()
        }]
    );
}

#[test]
fn standard_params_orders_multiple_load_images() {
    // 节点 id 数值序："9" < "105:15" < "114"（字符串序会把 "114" 错排到最前）。
    let graph = json!({
        "114": {"class_type": "LoadImage", "inputs": {"image": "b.png"}},
        "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
        "105:15": {"class_type": "LoadImage", "inputs": {"image": "c.png"}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.images,
        vec![
            FieldAddress {
                node_id: "9".into(),
                field: "image".into()
            },
            FieldAddress {
                node_id: "105:15".into(),
                field: "image".into()
            },
            FieldAddress {
                node_id: "114".into(),
                field: "image".into()
            },
        ]
    );
}

#[test]
fn standard_params_detects_load_video_and_load_audio() {
    let graph = json!({
        "1": {"class_type": "LoadVideo", "inputs": {"file": "clip.mp4"}},
        "2": {"class_type": "LoadAudio", "inputs": {"audio": "song.wav"}},
        "3": {"class_type": "LoadImage", "inputs": {"image": "x.png"}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.video,
        Some(FieldAddress {
            node_id: "1".into(),
            field: "file".into()
        })
    );
    assert_eq!(
        params.audio,
        Some(FieldAddress {
            node_id: "2".into(),
            field: "audio".into()
        })
    );
    assert_eq!(params.images.len(), 1);
}

#[test]
fn standard_params_detects_latent_size_node() {
    let graph = json!({
        "5": {"class_type": "EmptySD3LatentImage", "inputs": {"width": 1024, "height": 768, "batch_size": 1}},
        "7": {"class_type": "EmptyAceStepLatentAudio", "inputs": {"seconds": 30.0, "batch_size": 1}}
    });
    let params = standard_params(&graph);
    assert_eq!(params.size_node.as_deref(), Some("5"));
}

#[test]
fn standard_params_rejects_audio_latent_as_size_node() {
    // EmptyAceStepLatentAudio 仅含 seconds/batch_size，无 width/height。
    let graph = json!({
        "5": {"class_type": "EmptyAceStepLatentAudio", "inputs": {"seconds": 30.0, "batch_size": 1}}
    });
    let params = standard_params(&graph);
    assert_eq!(params.size_node, None);
}

#[test]
fn standard_params_detects_random_noise_seed() {
    // SamplerCustomAdvanced 图（H3/WAN 子图工作流）的种子持有于噪声源。
    let graph = json!({
        "105:14": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["105:15", 0]}},
        "105:15": {"class_type": "RandomNoise", "inputs": {"noise_seed": 757358688076805u64}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.seeds,
        vec![FieldAddress {
            node_id: "105:15".into(),
            field: "noise_seed".into()
        }]
    );
}

#[test]
fn apply_override_sets_nested_field() {
    let mut graph = sample_graph();
    apply_override(&mut graph, "6.filename_prefix", json!("renamed")).unwrap();
    assert_eq!(graph["6"]["inputs"]["filename_prefix"], json!("renamed"));
    assert!(apply_override(&mut graph, "999.text", json!("x")).is_err());
    assert!(apply_override(&mut graph, "no_dot", json!("x")).is_err());
}

#[test]
fn prompt_falls_back_to_domain_node_long_text_field() {
    // H3 形态：prompt 持于域节点字段（非 CLIPTextEncode）。
    let graph = json!({
        "105:104": {"class_type": "MiniMaxH3ImageToVideo",
            "inputs": {"prompt": "社论式科技产品短片，来自图 1 的 Ava 桌面端应用窗口悬浮展示。"}},
        "105:105": {"class_type": "Sink", "inputs": {"v": ["105:104", 0]}}
    });
    let params = standard_params(&graph);
    assert_eq!(
        params.prompt,
        Some(FieldAddress {
            node_id: "105:104".into(),
            field: "prompt".into()
        })
    );
}

#[test]
fn prompt_falls_back_to_primitive_multiline_value() {
    let graph = json!({
        "138": {"class_type": "PrimitiveStringMultiline",
            "inputs": {"value": "subject_definitions:\n<Subject 1> is the character avatar"}},
        "139": {"class_type": "Sink", "inputs": {"v": ["138", 0]}}
    });
    assert_eq!(
        standard_params(&graph).prompt,
        Some(FieldAddress {
            node_id: "138".into(),
            field: "value".into()
        })
    );
}

#[test]
fn prompt_long_text_fallback_skips_orphans_and_ambiguity() {
    // 孤儿长文本（无下游引用）不参与回退；两个被引用长文本则不识别。
    let orphan_only = json!({
        "1": {"class_type": "PrimitiveStringMultiline", "inputs": {"value": "an orphan prompt longer than the text threshold"}}
    });
    assert_eq!(standard_params(&orphan_only).prompt, None);
    let ambiguous = json!({
        "1": {"class_type": "PrimitiveStringMultiline", "inputs": {"value": "first prompt text that is long enough"}},
        "2": {"class_type": "PrimitiveStringMultiline", "inputs": {"value": "second prompt text that is long enough"}},
        "3": {"class_type": "Sink", "inputs": {"a": ["1", 0], "b": ["2", 0]}}
    });
    assert_eq!(standard_params(&ambiguous).prompt, None);
}
