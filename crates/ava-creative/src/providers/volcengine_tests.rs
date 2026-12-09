//! volcengine 创作模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::{image_size, parse_model_id, video_content};
use crate::types::{CreativeParams, CreativeTaskType};

#[test]
fn image_size_prefers_explicit_dimensions() {
    let params = CreativeParams {
        width: Some(2048),
        height: Some(1152),
        aspect_ratio: Some("16:9".to_string()),
        ..Default::default()
    };
    assert_eq!(image_size(&params), "2048x1152");
}

#[test]
fn image_size_maps_aspect_ratio_to_ark_sizes() {
    let ratio = |r: &str| CreativeParams {
        aspect_ratio: Some(r.to_string()),
        ..Default::default()
    };
    assert_eq!(image_size(&ratio("1:1")), "1024x1024");
    assert_eq!(image_size(&ratio("16:9")), "1280x720");
    assert_eq!(image_size(&ratio("9:16")), "720x1280");
    assert_eq!(image_size(&ratio("4:3")), "1152x864");
    assert_eq!(image_size(&ratio("3:4")), "864x1152");
    assert_eq!(image_size(&ratio("21:9")), "1512x648");
    // 未知比例回退 1:1。
    assert_eq!(image_size(&ratio("5:2")), "1024x1024");
    assert_eq!(image_size(&CreativeParams::default()), "1024x1024");
}

#[test]
fn parse_model_id_strips_provider_prefix() {
    let t = CreativeTaskType::TextToImage;
    assert_eq!(
        parse_model_id(Some("volcengine:doubao-seedream-5-5-261028"), t),
        "doubao-seedream-5-5-261028"
    );
    assert_eq!(parse_model_id(Some("doubao-seedance-1-0-pro"), t), "doubao-seedance-1-0-pro");
    // 空值按任务类型取缺省模型。
    assert_eq!(parse_model_id(None, t), "doubao-seedream-4-0-250828");
    assert_eq!(parse_model_id(Some(""), t), "doubao-seedream-4-0-250828");
    assert_eq!(
        parse_model_id(None, CreativeTaskType::TextToVideo),
        "doubao-seedance-1-0-pro-250528"
    );
}

#[test]
fn video_content_text_only_for_text_to_video() {
    let content = video_content("一只猫在奔跑", None, None);
    assert_eq!(
        content,
        vec![json!({ "type": "text", "text": "一只猫在奔跑" })]
    );
}

#[test]
fn video_content_image_as_first_frame() {
    let content = video_content("提示词", Some("https://example.com/a.png"), None);
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], json!("text"));
    assert_eq!(content[1]["type"], json!("image_url"));
    assert_eq!(content[1]["role"], json!("first_frame"));
    assert_eq!(
        content[1]["image_url"]["url"],
        json!("https://example.com/a.png")
    );
}

#[test]
fn video_content_video_as_reference_for_edit() {
    // 同时给 image 与 video 时，视频优先（编辑场景以源视频为基准）。
    let content = video_content(
        "提示词",
        Some("https://example.com/a.png"),
        Some("https://example.com/v.mp4"),
    );
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], json!("video_url"));
    assert_eq!(content[1]["role"], json!("reference_video"));
}
