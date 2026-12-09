//! `execute` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::config::ComfyConfig;
use serde_json::json;

#[test]
fn heartbeat_text_includes_queue_when_available() {
    assert_eq!(
        heartbeat_text(42, Some(1)),
        "生成中… 已等待 42 秒（队列剩余 1）"
    );
    assert_eq!(heartbeat_text(5, None), "生成中… 已等待 5 秒");
}

fn sample_graph() -> Value {
    json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "v1-5.safetensors"}},
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "pos", "clip": ["1", 1]}},
        "4": {"class_type": "KSampler", "inputs": {"seed": 42, "positive": ["2", 0]}},
        "6": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t"}}
    })
}

/// 无名图片上传辅助（按序填充）。
fn up(name: &str) -> ImageUpload {
    ImageUpload {
        slot: None,
        slot_addr: None,
        filename: name.to_string(),
    }
}

#[test]
fn prepare_applies_standard_then_overrides() {
    let mut overrides = serde_json::Map::new();
    overrides.insert("6.filename_prefix".to_string(), json!("ovr"));
    let prepared = prepare_graph(
        &sample_graph(),
        Some("hello"),
        Some(7),
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &overrides,
    )
    .unwrap();
    assert_eq!(prepared["2"]["inputs"]["text"], json!("hello"));
    assert_eq!(prepared["4"]["inputs"]["seed"], json!(7));
    assert_eq!(prepared["6"]["inputs"]["filename_prefix"], json!("ovr"));
}

#[test]
fn prepare_keeps_file_values_when_not_requested() {
    let prepared = prepare_graph(
        &sample_graph(),
        /*prompt*/ None,
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["2"]["inputs"]["text"], json!("pos"));
    assert_eq!(prepared["4"]["inputs"]["seed"], json!(42));
}

#[test]
fn prepare_requires_prompt_node_when_prompt_given() {
    let graph = json!({"1": {"class_type": "SaveImage", "inputs": {}}});
    let err = prepare_graph(
        &graph,
        Some("p"),
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_rejects_image_without_load_image_node() {
    let uploaded = UploadedMedia {
        images: vec![up("up.png")],
        ..Default::default()
    };
    let err = prepare_graph(
        &sample_graph(),
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_injects_multiple_images_in_node_id_order() {
    let graph = json!({
        "114": {"class_type": "LoadImage", "inputs": {"image": "b.png"}},
        "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}}
    });
    let uploaded = UploadedMedia {
        images: vec![up("1.png"), up("2.png")],
        ..Default::default()
    };
    let prepared = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    // 按节点 id 数值序（"9" < "114"）zip 注入。
    assert_eq!(prepared["9"]["inputs"]["image"], json!("1.png"));
    assert_eq!(prepared["114"]["inputs"]["image"], json!("2.png"));
}

#[test]
fn prepare_injects_fewer_images_than_nodes() {
    let graph = json!({
        "9": {"class_type": "LoadImage", "inputs": {"image": "keep.png"}},
        "10": {"class_type": "LoadImage", "inputs": {"image": "orig.png"}}
    });
    let uploaded = UploadedMedia {
        images: vec![up("up.png")],
        ..Default::default()
    };
    let prepared = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["9"]["inputs"]["image"], json!("up.png"));
    assert_eq!(prepared["10"]["inputs"]["image"], json!("orig.png"));
}

#[test]
fn prepare_rejects_images_overflow() {
    let graph = json!({"9": {"class_type": "LoadImage", "inputs": {"image": "x.png"}}});
    let uploaded = UploadedMedia {
        images: vec![up("1.png"), up("2.png")],
        ..Default::default()
    };
    let err = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_injects_video_and_audio() {
    let graph = json!({
        "1": {"class_type": "LoadVideo", "inputs": {"file": "a.mp4"}},
        "2": {"class_type": "LoadAudio", "inputs": {"audio": "b.wav"}}
    });
    let uploaded = UploadedMedia {
        video: Some("v.mp4".into()),
        audio: Some("a.wav".into()),
        ..Default::default()
    };
    let prepared = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["1"]["inputs"]["file"], json!("v.mp4"));
    assert_eq!(prepared["2"]["inputs"]["audio"], json!("a.wav"));
}

#[test]
fn prepare_rejects_video_without_load_video_node() {
    let uploaded = UploadedMedia {
        video: Some("v.mp4".into()),
        ..Default::default()
    };
    let err = prepare_graph(
        &sample_graph(),
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_rejects_audio_without_load_audio_node() {
    let uploaded = UploadedMedia {
        audio: Some("a.wav".into()),
        ..Default::default()
    };
    let err = prepare_graph(
        &sample_graph(),
        /*prompt*/ None,
        /*seed*/ None,
        &uploaded,
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_injects_latent_size() {
    let graph = json!({
        "3": {"class_type": "EmptySD3LatentImage", "inputs": {"width": 512, "height": 512, "batch_size": 1}}
    });
    let prepared = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &UploadedMedia::default(),
        Some(768),
        Some(1024),
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["3"]["inputs"]["width"], json!(768));
    assert_eq!(prepared["3"]["inputs"]["height"], json!(1024));
}

#[test]
fn prepare_rejects_partial_size() {
    let err = prepare_graph(
        &sample_graph(),
        /*prompt*/ None,
        /*seed*/ None,
        &UploadedMedia::default(),
        Some(512),
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_rejects_size_without_size_node() {
    let graph = json!({"1": {"class_type": "SaveImage", "inputs": {}}});
    let err = prepare_graph(
        &graph,
        /*prompt*/ None,
        /*seed*/ None,
        &UploadedMedia::default(),
        Some(512),
        Some(512),
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
}

#[test]
fn prepare_named_slot_occupies_and_unnamed_fills_rest() {
    let graph = json!({
        "114": {"class_type": "LoadImage", "inputs": {"image": "b.png"}},
        "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}}
    });
    let uploaded = UploadedMedia {
        images: vec![
            ImageUpload {
                slot: Some("image_2".into()),
                slot_addr: Some("114.image".into()),
                filename: "n.png".into(),
            },
            up("u.png"),
        ],
        ..Default::default()
    };
    // 具名槽位的文件名覆盖由 named_overrides_from_catalog 产出后合并传入。
    let mut overrides = serde_json::Map::new();
    overrides.insert("114.image".to_string(), json!("n.png"));
    let prepared = prepare_graph(
        &graph, /*prompt*/ None, /*seed*/ None, &uploaded, /*width*/ None,
        /*height*/ None, &overrides,
    )
    .unwrap();
    assert_eq!(prepared["114"]["inputs"]["image"], json!("n.png"));
    // 无名输入跳过被具名占用的槽位，按序填充剩余空槽。
    assert_eq!(prepared["9"]["inputs"]["image"], json!("u.png"));
}

/// 手工目录 fixture：双图 + 浮点（带值域）+ 枚举 + 种子。
fn catalog_fixture() -> Vec<catalog::CatalogParam> {
    use catalog::{MediaType, ParamKind, ScalarKind};
    vec![
        catalog::CatalogParam {
            name: "image".into(),
            node_id: "9".into(),
            field: "image".into(),
            kind: ParamKind::Media(MediaType::Image),
            default: json!("a.png"),
            options: vec![],
            min: None,
            max: None,
        },
        catalog::CatalogParam {
            name: "image_2".into(),
            node_id: "114".into(),
            field: "image".into(),
            kind: ParamKind::Media(MediaType::Image),
            default: json!("b.png"),
            options: vec![],
            min: None,
            max: None,
        },
        catalog::CatalogParam {
            name: "Duration".into(),
            node_id: "20".into(),
            field: "duration".into(),
            kind: ParamKind::Scalar(ScalarKind::Float),
            default: json!(5.0),
            options: vec![],
            min: Some(1.0),
            max: Some(10.0),
        },
        catalog::CatalogParam {
            name: "aspect_ratio".into(),
            node_id: "21".into(),
            field: "aspect_ratio".into(),
            kind: ParamKind::Scalar(ScalarKind::Enum),
            default: json!("16:9"),
            options: vec![json!("16:9"), json!("9:16")],
            min: None,
            max: None,
        },
        catalog::CatalogParam {
            name: "seed".into(),
            node_id: "30".into(),
            field: "seed".into(),
            kind: ParamKind::Seed,
            default: json!(1),
            options: vec![],
            min: None,
            max: None,
        },
        catalog::CatalogParam {
            name: "upscale".into(),
            node_id: "40".into(),
            field: "upscale".into(),
            kind: ParamKind::Scalar(ScalarKind::Bool),
            default: json!(false),
            options: vec![],
            min: None,
            max: None,
        },
    ]
}

#[test]
fn named_overrides_resolve_slots_params_and_validate() {
    let mut uploaded = UploadedMedia {
        images: vec![ImageUpload {
            slot: Some("image_2".into()),
            slot_addr: None,
            filename: "n.png".into(),
        }],
        ..Default::default()
    };
    let params = vec![
        NamedValue {
            name: "Duration".into(),
            value: json!(6.5),
        },
        NamedValue {
            name: "aspect_ratio".into(),
            value: json!("9:16"),
        },
    ];
    let overrides =
        named_overrides_from_catalog(&catalog_fixture(), &mut uploaded, &params).unwrap();
    assert_eq!(uploaded.images[0].slot_addr.as_deref(), Some("114.image"));
    assert_eq!(overrides.get("114.image"), Some(&json!("n.png")));
    assert_eq!(overrides.get("20.duration"), Some(&json!(6.5)));
    assert_eq!(overrides.get("21.aspect_ratio"), Some(&json!("9:16")));
}

#[test]
fn named_overrides_rejects_unknown_names_and_bad_values() {
    let fixture = catalog_fixture();
    let named_upload = |slot: &str| UploadedMedia {
        images: vec![ImageUpload {
            slot: Some(slot.into()),
            slot_addr: None,
            filename: "n.png".into(),
        }],
        ..Default::default()
    };
    // 未知图片槽位名。
    let err =
        named_overrides_from_catalog(&fixture, &mut named_upload("nope"), &[]).unwrap_err();
    assert!(err.to_string().contains("未知的图片槽位名"));
    // 未知参数名。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "nope".into(),
            value: json!(1),
        }],
    )
    .unwrap_err();
    assert!(err.to_string().contains("未知的参数名"));
    // 媒体参数不可经 params 传入（须走 images/video/audio）。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "image".into(),
            value: json!("x.png"),
        }],
    )
    .unwrap_err();
    assert!(err.to_string().contains("媒体输入"));
    // 枚举值域外。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "aspect_ratio".into(),
            value: json!("1:1"),
        }],
    )
    .unwrap_err();
    assert!(err.to_string().contains("不在枚举值域内"));
    // 种子不接受负值（路径级文案：期望 + 实际值 + 实际 JSON 类型）。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "seed".into(),
            value: json!(-1),
        }],
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `seed` 期望非负整数，收到 -1（number）"),
        "{err}"
    );
}

#[test]
fn numeric_param_values_coerce_string_numbers() {
    let overrides = named_overrides_from_catalog(
        &catalog_fixture(),
        &mut UploadedMedia::default(),
        &[
            NamedValue {
                name: "Duration".into(),
                value: json!("6.5"),
            },
            NamedValue {
                name: "seed".into(),
                value: json!("42"),
            },
        ],
    )
    .unwrap();
    assert_eq!(overrides.get("20.duration"), Some(&json!(6.5)));
    assert_eq!(overrides.get("30.seed"), Some(&json!(42)));
}

#[test]
fn param_value_type_errors_use_path_style_message() {
    // 字符串非数字：报错带期望与实际。
    let err = named_overrides_from_catalog(
        &catalog_fixture(),
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "Duration".into(),
            value: json!("abc"),
        }],
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `Duration` 期望数值，收到 \"abc\"（string）"),
        "{err}"
    );
    // 布尔不接受字符串 "true"（宽松 coerce 洞仅对数值开放）。
    let err = named_overrides_from_catalog(
        &catalog_fixture(),
        &mut UploadedMedia::default(),
        &[NamedValue {
            name: "upscale".into(),
            value: json!("true"),
        }],
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("参数 `upscale` 期望布尔，收到 \"true\"（string）"),
        "{err}"
    );
}

/// H3 视频工作流 fixture：无 CLIPTextEncode，`MiniMaxH3ImageToVideo` 持单长文本
/// prompt 字段（模拟 video_minimax_h3_i2v；standard 长文本回退可识别）。
fn video_graph_single_text() -> Value {
    json!({
        "11": {"class_type": "CLIPLoader", "inputs": {"clip_name": "clip.safetensors"}},
        "10": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {
            "prompt": "一支关于桌面应用演示的科技短片，画面克制而富有电影质感",
            "clip": ["11", 0]}},
        "12": {"class_type": "SaveVideo", "inputs": {"video": ["10", 0]}}
    })
}

/// 双长文本候选工作流：standard 长文本回退无法消歧（多候选），目录含两个
/// Text 参数（negative_prompt / prompt，按目录序字段名字母序）。
fn video_graph_two_texts() -> Value {
    json!({
        "11": {"class_type": "CLIPLoader", "inputs": {"clip_name": "clip.safetensors"}},
        "10": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {
            "negative_prompt": "模糊、低质量、畸变等负面提示词的占位长文本",
            "prompt": "一支关于桌面应用演示的科技短片，画面克制而富有电影质感",
            "clip": ["11", 0]}},
        "12": {"class_type": "SaveVideo", "inputs": {"video": ["10", 0]}}
    })
}

/// 混合工作流：CLIPTextEncode（标准 prompt）与 H3 文本节点并存。
fn hybrid_graph() -> Value {
    json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "v1.safetensors"}},
        "2": {"class_type": "CLIPTextEncode", "inputs": {"text": "pos", "clip": ["1", 1]}},
        "10": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {
            "prompt": "一支关于桌面应用演示的科技短片，画面克制而富有电影质感",
            "clip": ["1", 1]}},
        "4": {"class_type": "KSampler", "inputs": {"seed": 1, "positive": ["2", 0], "model": ["1", 0]}},
        "6": {"class_type": "SaveImage", "inputs": {"filename_prefix": "t", "images": ["4", 0]}}
    })
}

#[test]
fn prepare_prompt_injects_video_workflow_text_field() {
    let prepared = prepare_graph(
        &video_graph_single_text(),
        Some("新提示词"),
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["10"]["inputs"]["prompt"], json!("新提示词"));
}

#[test]
fn prepare_prompt_falls_back_to_first_catalog_text_param() {
    // standard 长文本回退无法消歧（两个候选）→ 目录首个 Text 参数
    //（同节点按字段名字母序：negative_prompt < prompt）。
    let prepared = prepare_graph(
        &video_graph_two_texts(),
        Some("新提示词"),
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["10"]["inputs"]["negative_prompt"], json!("新提示词"));
}

#[test]
fn prepare_prompt_prefers_standard_node_over_catalog_text() {
    let prepared = prepare_graph(
        &hybrid_graph(),
        Some("新提示词"),
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap();
    assert_eq!(prepared["2"]["inputs"]["text"], json!("新提示词"));
    assert_eq!(
        prepared["10"]["inputs"]["prompt"],
        json!("一支关于桌面应用演示的科技短片，画面克制而富有电影质感"),
        "标准节点存在时不得回退注入目录 Text 参数"
    );
}

#[test]
fn prepare_prompt_still_errors_without_any_text_target() {
    let graph = json!({"1": {"class_type": "SaveImage", "inputs": {}}});
    let err = prepare_graph(
        &graph,
        Some("p"),
        /*seed*/ None,
        &UploadedMedia::default(),
        /*width*/ None,
        /*height*/ None,
        &serde_json::Map::new(),
    )
    .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
    assert!(err.to_string().contains("prompt 注入点"), "{err}");
}

/// 3b：prompt 注入点缺失时须在媒体上传之前报错——client 指向必然拒绝连接的
/// 端口，若编排先上传会得到 Connection 错误而非 InvalidWorkflow。
#[tokio::test]
async fn run_workflow_validates_injection_points_before_upload() {
    let client = ComfyClient::new(ComfyConfig::new("http://127.0.0.1:1")).unwrap();
    let request = RunRequest {
        prompt: Some("p".into()),
        images: vec![NamedMedia::unnamed(MediaInput::Bytes {
            data: vec![1, 2],
            filename: "a.png".into(),
        })],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("ava_comfy_exec_{}", std::process::id()));
    let err = run_workflow(
        &client,
        json!({"1": {"class_type": "SaveImage", "inputs": {}}}),
        request,
        &dir,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ComfyError::InvalidWorkflow(_)),
        "校验应先于任何网络调用，实际: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 3c 端到端：顶层 prompt 与 params 同名参数指向同一注入点 → 显式报错
///（先于 submit；object_info 不可达时按空值域降级仍可判定冲突）。
#[tokio::test]
async fn run_workflow_rejects_dual_channel_conflict_before_submit() {
    let client = ComfyClient::new(ComfyConfig::new("http://127.0.0.1:1")).unwrap();
    let request = RunRequest {
        prompt: Some("顶层提示词".into()),
        params: vec![NamedValue {
            name: "prompt".into(),
            value: json!("参数通道提示词"),
        }],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("ava_comfy_exec_{}", std::process::id()));
    let err = run_workflow(&client, video_graph_single_text(), request, &dir, None)
        .await
        .unwrap_err();
    assert!(matches!(err, ComfyError::InvalidParams(_)), "实际: {err}");
    assert!(err.to_string().contains("params"), "{err}");
    assert!(err.to_string().contains("顶层"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dual_channel_conflicts_reject_same_address() {
    let mut fixture = catalog_fixture();
    fixture.push(catalog::CatalogParam {
        name: "prompt".into(),
        node_id: "50".into(),
        field: "prompt".into(),
        kind: catalog::ParamKind::Text,
        default: json!("默认提示词文本需要足够长才能进入目录分类"),
        options: vec![],
        min: None,
        max: None,
    });
    let params = [NamedValue {
        name: "prompt".into(),
        value: json!("x"),
    }];
    // 地址重合：两条来源（顶层 prompt 与 params.prompt）都必须出现在错误中。
    let top_level = [InjectionSite {
        field: "prompt",
        address: "50.prompt".into(),
    }];
    let err =
        check_dual_channel_conflicts(&fixture, &params, /*top_level*/ &top_level).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("params"), "{message}");
    assert!(message.contains("顶层"), "{message}");
    assert!(message.contains("50.prompt"), "{message}");
    // 地址不重合：允许共存（两条通道注入不同字段）。
    let other = [InjectionSite {
        field: "prompt",
        address: "6.text".into(),
    }];
    check_dual_channel_conflicts(&fixture, &params, /*top_level*/ &other).unwrap();
}

#[test]
fn numeric_params_rejected_outside_min_max() {
    let fixture = catalog_fixture();
    // 超上界（值域 [1, 10]）。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue { name: "Duration".into(), value: json!(20.0) }],
    )
    .unwrap_err();
    assert!(err.to_string().contains("超出值域 [1, 10]"), "{err}");
    // 超下界。
    let err = named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue { name: "Duration".into(), value: json!(0.5) }],
    )
    .unwrap_err();
    assert!(err.to_string().contains("超出值域 [1, 10]"), "{err}");
    // 边界值与域内值通过；无值域参数（seed）不受影响。
    for value in [json!(1), json!(10), json!(6.5)] {
        named_overrides_from_catalog(
            &fixture,
            &mut UploadedMedia::default(),
            &[NamedValue { name: "Duration".into(), value }],
        )
        .unwrap();
    }
    named_overrides_from_catalog(
        &fixture,
        &mut UploadedMedia::default(),
        &[NamedValue { name: "seed".into(), value: json!(123456789u64) }],
    )
    .unwrap();
}
