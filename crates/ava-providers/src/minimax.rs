//! MiniMax 供应商模块（与聊天 provider 平级）。
//!
//! - 聊天：`send_message` / `stream_message` 委托 openai 兼容共享内核。
//! - 模型：`list_models` 调用公开 `/v1/models` 拉取文本对话模型，并**补充**官方
//!   创作模型（视频/图像/语音）常量表——MiniMax 的 `/v1/models` 只返回文本模型，
//!   创作模型无列表接口，只能按官方文档维护（见 `MINIMAX_CREATIVE`）。

use async_trait::async_trait;

use crate::capabilities::ModelKind;
use crate::error::Result;
use crate::models::{build_entry, ModelEntry};
use crate::openai_compat::chat::{self, CompatConfig};
use crate::provider::{EventStream, ModelListProvider, Provider, ProviderKind};
use crate::transport::RetryListener;
use crate::types::{MessageRequest, MessageResponse};
use serde_json::json;

/// MiniMax 官方模型同步端点（`/v1/models`）。
pub const MINIMAX_BASE_URL: &str = "https://api.minimaxi.com/v1";

/// 创作模型条目：`(model_id, name, kind, tags[], request_modality[], response_modality[])`。
type MinimaxCreativeEntry = (
    &'static str,
    &'static str,
    ModelKind,
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
);

/// MiniMax 官方创作模型（`/v1/models` 不返回，按官方文档维护）。
///
/// 供 `derive_task_types` 由 tags+模态派生细粒度任务类型。
const MINIMAX_CREATIVE: &[MinimaxCreativeEntry] = &[
    // ---- 视频生成（Hailuo 系列，v1 接口）----
    (
        "MiniMax-Hailuo-2.3",
        "MiniMax Hailuo 2.3",
        ModelKind::VideoGeneration,
        &["VG"],
        &["Text", "Image"],
        &["Video"],
    ),
    (
        "MiniMax-Hailuo-2.3-Fast",
        "MiniMax Hailuo 2.3 Fast",
        ModelKind::VideoGeneration,
        &["VG"],
        &["Text", "Image"],
        &["Video"],
    ),
    (
        "MiniMax-Hailuo-02",
        "MiniMax Hailuo 02",
        ModelKind::VideoGeneration,
        &["VG"],
        &["Text", "Image"],
        &["Video"],
    ),
    // ---- 视频生成（H3，v2 接口，多模态参考）----
    (
        "MiniMax-H3",
        "MiniMax H3",
        ModelKind::VideoGeneration,
        &["VG"],
        &["Text", "Image", "Video", "Audio"],
        &["Video"],
    ),
    // ---- 图像生成 ----
    (
        "image-01",
        "MiniMax Image-01",
        ModelKind::ImageGeneration,
        &["IG"],
        &["Text", "Image"],
        &["Image"],
    ),
    (
        "image-01-live",
        "MiniMax Image-01 Live",
        ModelKind::ImageGeneration,
        &["IG"],
        &["Text"],
        &["Image"],
    ),
    // ---- 语音合成（TTS）----
    (
        "speech-2.8-hd",
        "MiniMax Speech 2.8 HD",
        ModelKind::Tts,
        &["TTS"],
        &["Text"],
        &["Audio"],
    ),
    (
        "speech-2.8-turbo",
        "MiniMax Speech 2.8 Turbo",
        ModelKind::Tts,
        &["TTS"],
        &["Text"],
        &["Audio"],
    ),
];

/// MiniMax 供应商模型源：`Provider`（委托内核）+ `ModelListProvider`（`/v1/models` + 创作枚举）。
pub struct MiniMaxModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl MiniMaxModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 `/v1`，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            MINIMAX_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }
}

#[async_trait]
impl Provider for MiniMaxModelSource {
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
impl ModelListProvider for MiniMaxModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        // 1) 公开 /v1/models 拉取文本对话模型。
        let mut out = crate::openai_compat::list_standard_models(
            &self.id,
            &self.base_url,
            self.api_key.as_deref(),
        )
        .await;
        // 2) 补充官方创作模型（无列表接口，按文档维护；tags+模态供任务类型派生）。
        for (model_id, name, kind, tags, req_mod, resp_mod) in MINIMAX_CREATIVE {
            let raw = json!({
                "model": model_id,
                "name": name,
                "capabilities": tags,
                "inference_metadata": {
                    "request_modality": req_mod,
                    "response_modality": resp_mod,
                },
            });
            out.push(build_entry(
                &self.id,
                model_id,
                name,
                *kind,
                &raw,
                Some("MiniMax 官方创作模型".to_string()),
            ));
        }
        out
    }
}

#[cfg(test)]
#[path = "minimax_tests.rs"]
mod tests;