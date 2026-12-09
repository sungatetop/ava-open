//! DeepSeek 供应商模块（与聊天 provider 平级）。
//!
//! - 聊天：`send_message` / `stream_message` 委托 openai 兼容共享内核。
//! - 模型：`list_models` 走标准 `GET {base}/models`（+ 创作兜底）。

use async_trait::async_trait;

use crate::error::Result;
use crate::models::ModelEntry;
use crate::openai_compat::{chat, list_standard_models, CompatConfig};
use crate::provider::{EventStream, ModelListProvider, Provider, ProviderKind};
use crate::transport::RetryListener;
use crate::types::{MessageRequest, MessageResponse};

/// DeepSeek 官方模型同步端点（`/v1/models`）。
pub const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com/v1";

/// DeepSeek 供应商模型源：`Provider`（委托内核）+ `ModelListProvider`（标准 /models）。
pub struct DeepSeekModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl DeepSeekModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 `/v1`，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            DEEPSEEK_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }
}

#[async_trait]
impl Provider for DeepSeekModelSource {
    async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        let cfg = CompatConfig::from_chat(&self.base_url, self.api_key.as_ref());
        chat::send(&cfg, request, on_retry).await
    }

    async fn stream_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        let cfg = CompatConfig::from_chat(&self.base_url, self.api_key.as_ref());
        chat::stream(&cfg, request, on_retry).await
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }
}

#[async_trait]
impl ModelListProvider for DeepSeekModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        list_standard_models(&self.id, &self.base_url, self.api_key.as_deref()).await
    }
}