//! `catalog` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

fn object_info() -> Value {
    json!({
        "ResolutionSelector": {"input": {"required": {
            "aspect_ratio": [["1:1 (Square)", "16:9 (Widescreen)"], {"default": "1:1 (Square)"}],
            "megapixels": ["FLOAT", {"default": 0.4}]
        }}},
        "PrimitiveBoolean": {"input": {"required": {"value": ["BOOLEAN"]}}},
        "ImageScaleToTotalPixels": {"input": {"required": {
            "upscale_method": [["nearest-exact", "lanczos"]],
            "megapixels": ["FLOAT"]
        }}},
        "RTDETR_detect": {"input": {"required": {
            "class_name": ["COMBO", {"options": ["person", "dog"]}],
            "threshold": ["FLOAT"]
        }}},
        "PrimitiveIntBounded": {"input": {"required": {
            "value": ["INT", {"default": 20, "min": 1, "max": 100}]
        }}}
    })
}

#[test]
fn classifies_media_seed_and_whitelist_steps() {
    let graph = json!({
        "1": {"class_type": "KSampler", "inputs": {"seed": 42, "steps": 20, "cfg": 1.5,
            "sampler_name": "euler", "model": ["9", 0]}},
        "2": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
        "3": {"class_type": "LoadVideo", "inputs": {"file": "c.mp4"}},
        "4": {"class_type": "LoadAudio", "inputs": {"audio": "s.wav"}},
        "5": {"class_type": "BasicScheduler", "inputs": {"steps": 8, "denoise": 1.0, "model": ["9", 0]}},
        "6": {"class_type": "RandomNoise", "inputs": {"noise_seed": 757358688076805u64}},
        "9": {"class_type": "UNETLoader", "inputs": {"unet_name": "x"}},
        "20": {"class_type": "Sink", "inputs": {
            "a": ["1", 0], "b": ["2", 0], "c": ["3", 0], "d": ["4", 0], "e": ["5", 0], "f": ["6", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let by = |name: &str| {
        catalog
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    assert_eq!(by("seed").kind, ParamKind::Seed);
    assert_eq!(by("seed").node_id, "1");
    // 两个种子同 base 计数：KSampler.seed → "seed"，RandomNoise.noise_seed → "seed_2"。
    let noise = catalog
        .iter()
        .find(|p| p.node_id == "6")
        .unwrap_or_else(|| panic!("missing RandomNoise param"));
    assert_eq!(noise.kind, ParamKind::Seed);
    assert_eq!(noise.name, "seed_2");
    assert_eq!(by("steps").kind, ParamKind::Scalar(ScalarKind::Int));
    assert_eq!(by("steps").node_id, "1");
    // 白名单穿透：调度面 BasicScheduler.steps 同样入目录（回退名 steps_2）。
    let sched_steps = catalog
        .iter()
        .find(|p| p.node_id == "5")
        .unwrap_or_else(|| panic!("missing BasicScheduler.steps param"));
    assert_eq!(sched_steps.kind, ParamKind::Scalar(ScalarKind::Int));
    assert_eq!(sched_steps.name, "steps_2");
    assert_eq!(by("image").kind, ParamKind::Media(MediaType::Image));
    assert_eq!(by("video").kind, ParamKind::Media(MediaType::Video));
    assert_eq!(by("audio").kind, ParamKind::Media(MediaType::Audio));
    // 类级排除：cfg/denoise/sampler_name/unet_name 不进目录。
    assert!(catalog.iter().all(|p| !matches!(
        p.field.as_str(),
        "cfg" | "denoise" | "sampler_name" | "unet_name"
    )));
}

#[test]
fn orphan_nodes_are_excluded() {
    let graph = json!({
        "1": {"class_type": "PrimitiveBoolean", "inputs": {"value": false}},
        "2": {"class_type": "PrimitiveInt", "inputs": {"value": 3}},
        "3": {"class_type": "Sink", "inputs": {"n": ["2", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].node_id, "2");
}

#[test]
fn long_text_on_domain_node_is_prompt() {
    let graph = json!({
        "1": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {"prompt": "a very long prompt that exceeds twenty four characters"}},
        "2": {"class_type": "PrimitiveStringMultiline", "inputs": {"value": "short"}},
        "3": {"class_type": "Sink", "inputs": {"a": ["1", 0], "b": ["2", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let texts: Vec<_> = catalog
        .iter()
        .filter(|p| p.kind == ParamKind::Text)
        .collect();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].node_id, "1");
    assert_eq!(texts[0].field, "prompt");
    assert_eq!(texts[0].name, "prompt");
}

#[test]
fn enum_options_and_generic_title_fallback() {
    let graph = json!({
        "1": {"class_type": "ResolutionSelector", "inputs": {"aspect_ratio": "16:9 (Widescreen)", "megapixels": 0.4},
            "_meta": {"title": "Resolution Selector"}},
        "2": {"class_type": "Sink", "inputs": {"r": ["1", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let ratio = catalog.iter().find(|p| p.field == "aspect_ratio").unwrap();
    assert_eq!(ratio.kind, ParamKind::Scalar(ScalarKind::Enum));
    assert_eq!(ratio.options.len(), 2);
    assert_eq!(ratio.name, "aspect_ratio");
    let mp = catalog.iter().find(|p| p.field == "megapixels").unwrap();
    assert_eq!(mp.kind, ParamKind::Scalar(ScalarKind::Float));
}

#[test]
fn combo_tag_format_yields_options() {
    // 新式 object_info 规格：["COMBO", {"options": […]}]。
    let graph = json!({
        "1": {"class_type": "RTDETR_detect", "inputs": {"class_name": "person", "threshold": 0.5}},
        "2": {"class_type": "Sink", "inputs": {"d": ["1", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let class_name = catalog.iter().find(|p| p.field == "class_name").unwrap();
    assert_eq!(class_name.kind, ParamKind::Scalar(ScalarKind::Enum));
    assert_eq!(class_name.options, vec![json!("person"), json!("dog")]);
    let threshold = catalog.iter().find(|p| p.field == "threshold").unwrap();
    assert_eq!(threshold.kind, ParamKind::Scalar(ScalarKind::Float));
}

#[test]
fn int_ranges_flow_from_object_info() {
    // INT 规格的 min/max 进目录；无规格的枚举不携带范围。
    let graph = json!({
        "1": {"class_type": "PrimitiveIntBounded", "inputs": {"value": 20}},
        "2": {"class_type": "Sink", "inputs": {"v": ["1", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].kind, ParamKind::Scalar(ScalarKind::Int));
    assert_eq!(catalog[0].min, Some(1.0));
    assert_eq!(catalog[0].max, Some(100.0));

    let enum_graph = json!({
        "1": {"class_type": "RTDETR_detect", "inputs": {"class_name": "person"}},
        "2": {"class_type": "Sink", "inputs": {"d": ["1", 0]}}
    });
    let catalog = build_param_catalog(&enum_graph, &object_info()).unwrap();
    let class_name = catalog.iter().find(|p| p.field == "class_name").unwrap();
    assert_eq!(class_name.min, None);
    assert_eq!(class_name.max, None);
}

#[test]
fn generic_title_comparison_ignores_spaces() {
    // 画布默认标题可能无空格（'RandomNoise'），仍视为通用标题 → 回退 'seed'。
    let graph = json!({
        "1": {"class_type": "RandomNoise", "inputs": {"noise_seed": 42u64}, "_meta": {"title": "RandomNoise"}},
        "2": {"class_type": "Sink", "inputs": {"n": ["1", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].name, "seed");
}

#[test]
fn semantic_titles_win_and_collisions_get_suffixes() {
    let graph = json!({
        "1": {"class_type": "PrimitiveFloat", "inputs": {"value": 5.0}, "_meta": {"title": "Float (Duration)"}},
        "2": {"class_type": "PrimitiveFloat", "inputs": {"value": 1.5}, "_meta": {"title": "Float (Duration)"}},
        "3": {"class_type": "PrimitiveFloat", "inputs": {"value": 8.0}},
        "4": {"class_type": "Sink", "inputs": {"a": ["1", 0], "b": ["2", 0], "c": ["3", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let names: Vec<_> = catalog.iter().map(|p| p.name.as_str()).collect();
    // 同名重复参数保留语义名 + 序号后缀；无语义者回退字段名。
    assert_eq!(
        names,
        vec!["Float (Duration)", "Float (Duration)_2", "value"]
    );
}

#[test]
fn media_slots_named_by_node_id_order() {
    let graph = json!({
        "114": {"class_type": "LoadImage", "inputs": {"image": "b.png"}},
        "9": {"class_type": "LoadImage", "inputs": {"image": "a.png"}},
        "20": {"class_type": "Sink", "inputs": {"x": ["114", 0], "y": ["9", 0]}}
    });
    let catalog = build_param_catalog(&graph, &object_info()).unwrap();
    let names: Vec<_> = catalog
        .iter()
        .map(|p| (p.name.as_str(), p.node_id.as_str()))
        .collect();
    assert_eq!(names, vec![("image", "9"), ("image_2", "114")]);
}

#[test]
fn non_object_graph_rejected() {
    // 顶层数组/字符串等非映射形态报错；`{"nodes": []}` 虽是对象但无节点，
    // 由 validate_api_graph 在导入时拦截（UI 格式）。
    assert!(build_param_catalog(&json!([]), &object_info()).is_err());
    assert!(build_param_catalog(&json!("x"), &object_info()).is_err());
}
