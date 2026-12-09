//! `vision` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use async_trait::async_trait;

#[test]
fn mime_inferred_from_extension() {
    assert_eq!(mime_for_path(Path::new("a.jpg")), "image/jpeg");
    assert_eq!(mime_for_path(Path::new("a.jpeg")), "image/jpeg");
    assert_eq!(mime_for_path(Path::new("a.png")), "image/png");
    assert_eq!(mime_for_path(Path::new("a.webp")), "image/webp");
    assert_eq!(mime_for_path(Path::new("a.unknown")), "image/png");
}

#[test]
fn new_builds_tool() {
    let tool = AnalyzeImageTool::new(Arc::new(MockProvider), "mock");
    assert_eq!(tool.model, "mock");
}

struct MockProvider;
#[async_trait]
impl Provider for MockProvider {
    async fn send_message(
        &self,
        _request: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> ava_providers::Result<ava_providers::types::MessageResponse> {
        unreachable!()
    }
    async fn stream_message(
        &self,
        _request: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> ava_providers::Result<ava_providers::provider::EventStream> {
        unreachable!()
    }
    fn kind(&self) -> ava_providers::ProviderKind {
        ava_providers::ProviderKind::OpenAiCompatible
    }
}
