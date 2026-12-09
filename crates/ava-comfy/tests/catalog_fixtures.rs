//! 参数目录识别：golden fixture 全量构建 + 关键断言（离线，无需实例）。
//!
//! 依据设计文档 `comfyui-connection-module-design.md` §6.1 的数据流识别规则，
//! 对 17 个实例工作流的转换产物（`tests/fixtures/golden_api/`）验证目录质量。

use ava_comfy::{build_param_catalog, MediaType, ParamKind, ScalarKind};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

// 辅助函数保持无 panic（clippy allow-*-in-tests 仅识别测试函数体）。
fn load_json(path: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn object_info() -> Result<Value, Box<dyn std::error::Error>> {
    load_json(&fixtures_dir().join("object_info_min.json"))
}

fn golden_dir() -> PathBuf {
    fixtures_dir().join("golden_api")
}

fn load_golden(name: &str) -> Result<Value, Box<dyn std::error::Error>> {
    load_json(&golden_dir().join(format!("{name}.json")))
}

fn catalog_of(name: &str) -> Result<Vec<ava_comfy::CatalogParam>, Box<dyn std::error::Error>> {
    let graph = load_golden(name)?;
    let object_info = object_info()?;
    Ok(build_param_catalog(&graph, &object_info)?)
}

fn find(
    catalog: &[ava_comfy::CatalogParam],
    pred: impl Fn(&ava_comfy::CatalogParam) -> bool,
) -> &ava_comfy::CatalogParam {
    catalog.iter().find(|p| pred(p)).unwrap_or_else(|| {
        panic!(
            "目录中缺少满足条件的参数；现有目录: {:?}",
            catalog
                .iter()
                .map(|p| (p.name.as_str(), p.node_id.as_str(), p.field.as_str()))
                .collect::<Vec<_>>()
        )
    })
}

const WORKFLOW_COUNT: usize = 17;

#[test]
fn all_golden_workflows_build_catalog() {
    let object_info = object_info().unwrap();
    let mut built = 0;
    for entry in std::fs::read_dir(golden_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let graph = load_json(&path).unwrap();
        let catalog = build_param_catalog(&graph, &object_info).unwrap();
        // 参数名全目录唯一（回退命名保证）。
        let names: std::collections::HashSet<_> = catalog.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names.len(),
            catalog.len(),
            "{} 存在重名参数",
            path.display()
        );
        built += 1;
    }
    assert_eq!(built, WORKFLOW_COUNT);
}

#[test]
fn multiframe_catalog_covers_human_inputs() {
    let catalog = catalog_of("video_minimax_h3_multiframe_reference").unwrap();
    assert_eq!(
        catalog
            .iter()
            .filter(|p| p.kind == ParamKind::Media(MediaType::Image))
            .count(),
        4,
        "应有 4 个图片槽位"
    );
    // 语义标题优先。
    let prompt = find(&catalog, |p| p.kind == ParamKind::Text);
    assert_eq!(prompt.name, "Input Text (Prompt)");
    assert_eq!(prompt.node_id, "138");
    let seed = find(&catalog, |p| p.kind == ParamKind::Seed);
    assert_eq!(seed.node_id, "129");
    let duration = find(&catalog, |p| p.name == "Float (Duration)");
    assert_eq!(duration.kind, ParamKind::Scalar(ScalarKind::Float));
    let frame_times: Vec<_> = catalog
        .iter()
        .filter(|p| p.name.starts_with("Frame Index (Second)"))
        .collect();
    assert_eq!(frame_times.len(), 3);
    assert_eq!(frame_times[0].name, "Frame Index (Second)");
    assert_eq!(frame_times[1].name, "Frame Index (Second)_2");
    assert_eq!(frame_times[2].name, "Frame Index (Second)_3");
    assert_eq!(frame_times[0].default, serde_json::json!(1.5));
    let lora = find(&catalog, |p| p.name == "Boolean (Enable Lightning LoRA)");
    assert_eq!(lora.kind, ParamKind::Scalar(ScalarKind::Bool));
    // 派生表达式不进目录。
    assert!(catalog.iter().all(|p| p.field != "expression"));
    // 分辨率枚举带值域。
    let ratio = find(&catalog, |p| p.field == "aspect_ratio");
    assert_eq!(ratio.kind, ParamKind::Scalar(ScalarKind::Enum));
    assert!(!ratio.options.is_empty());
}

#[test]
fn fun_controlnet_excludes_orphan_and_exposes_control_video() {
    let catalog = catalog_of("video_minimax_h3_fun_controlnet_union").unwrap();
    let video = find(&catalog, |p| p.kind == ParamKind::Media(MediaType::Video));
    assert_eq!(video.node_id, "174");
    // 画布遗留的未连接重复开关（节点 712）不入目录。
    assert!(catalog.iter().all(|p| p.node_id != "712"));
    let strength = find(&catalog, |p| p.node_id == "172" && p.field == "strength");
    assert_eq!(strength.kind, ParamKind::Scalar(ScalarKind::Float));
}

#[test]
fn fasth3_steps_whitelist_bypasses_scheduler_exclusion() {
    let catalog = catalog_of("video_fastvideo_fasth3_i2v").unwrap();
    let steps = find(&catalog, |p| p.node_id == "105:9" && p.field == "steps");
    assert_eq!(steps.kind, ParamKind::Scalar(ScalarKind::Int));
    assert_eq!(steps.default, serde_json::json!(8));
}

#[test]
fn i2v_prompt_lives_on_domain_node_field() {
    let catalog = catalog_of("video_minimax_h3_i2v").unwrap();
    let prompt = find(&catalog, |p| p.kind == ParamKind::Text);
    assert_eq!(prompt.node_id, "105:104");
    assert_eq!(prompt.field, "prompt");
}

#[test]
fn t2v_has_no_media_inputs() {
    let catalog = catalog_of("video_minimax_h3_t2v").unwrap();
    assert!(
        catalog
            .iter()
            .all(|p| !matches!(p.kind, ParamKind::Media(_))),
        "t2v 不应有任何媒体输入"
    );
    assert!(find(&catalog, |p| p.kind == ParamKind::Text).node_id == "140:131");
}

#[test]
fn r2v_two_image_slots_get_positional_fallback_names() {
    let catalog = catalog_of("video_minimax_h3_r2v").unwrap();
    let images: Vec<_> = catalog
        .iter()
        .filter(|p| p.kind == ParamKind::Media(MediaType::Image))
        .collect();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].name, "image");
    assert_eq!(images[1].name, "image_2");
}
