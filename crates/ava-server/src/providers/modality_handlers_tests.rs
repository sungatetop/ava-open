//! `modality_handlers` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn target(provider: &str, protocol: &str, base_url: &str) -> ModalityTarget {
    ModalityTarget {
        provider_name: provider.to_string(),
        model_id: "m1".to_string(),
        protocol: protocol.to_string(),
        base_url: base_url.to_string(),
    }
}

#[test]
fn resolve_handler_dispatches_by_provider_then_protocol() {
    // 专用注册表：DashScope 图像（provider 名不区分大小写）。
    let h = resolve_handler(
        &target("DashScope", "dashscope", "https://x/compatible-mode/v1"),
        Modality::Image,
        Some("sk-1"),
    )
    .unwrap();
    assert!(matches!(h, ModalityHandler::DashScopeImage(_)));
    // 专用注册表：智谱视频。
    let h = resolve_handler(
        &target("zhipu", "openai", "https://x/v4"),
        Modality::Video,
        Some("k"),
    )
    .unwrap();
    assert!(matches!(h, ModalityHandler::ZhipuVideo(_)));
    // 无专用实现 → openai 协议通用回退。
    let h = resolve_handler(
        &target("custom", "openai", "https://x/v1"),
        Modality::Image,
        None,
    )
    .unwrap();
    assert!(matches!(h, ModalityHandler::OpenAiImages(_)));
}

#[test]
fn resolve_handler_unsupported_reports_clear_error() {
    // dashscope 视频无专用 handler 且协议非 openai。
    let err = resolve_handler(
        &target("dashscope", "dashscope", "https://x/api/v1"),
        Modality::Video,
        Some("k"),
    )
    .err()
    .unwrap();
    assert!(
        err.contains("暂不支持图像") || err.contains("暂不支持视频"),
        "实际: {err}"
    );
    // 未知协议 + 无专用实现。
    let err = resolve_handler(&target("custom", "xyz", "https://x"), Modality::Image, None)
        .err()
        .unwrap();
    assert!(err.contains("暂不支持图像"), "实际: {err}");
}

#[test]
fn dashscope_base_relabels_compatible_mode() {
    assert_eq!(
        dashscope_native_base("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "https://dashscope.aliyuncs.com/api/v1"
    );
    // 原生端点原样保留。
    assert_eq!(
        dashscope_native_base("https://dashscope.aliyuncs.com/api/v1/"),
        "https://dashscope.aliyuncs.com/api/v1"
    );
}

#[tokio::test]
async fn openai_images_poll_passthrough_resource_urls() {
    let h = OpenAiImagesHandler::new("https://x/v1".into(), None);
    // 同步完成的资源（http / data: 前缀）→ 恒 Succeeded。
    let ok = h.poll("https://cdn.example/img.png").await.unwrap();
    assert_eq!(
        ok,
        ModalityStatus::Succeeded {
            urls: vec!["https://cdn.example/img.png".to_string()]
        }
    );
    assert!(h.poll("task-1").await.is_err());
    assert!(h.cancel("task-1").await.is_err());
}
