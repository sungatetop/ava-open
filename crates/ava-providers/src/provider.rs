//! Provider 抽象与注册表。
//!
//! 配置一律显式传入，**不从环境变量读取**，保证通用性与可测性。

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::capabilities::{capabilities_for, ModelCapabilities};
use crate::error::Result;
use crate::models::ModelEntry;
use crate::transport::RetryListener;
use crate::types::{MessageRequest, MessageResponse, StreamEvent};

/// 流式事件序列。
pub type EventStream = Box<dyn futures_util::Stream<Item = Result<StreamEvent>> + Send + Unpin>;

/// Provider 类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    OpenAiCompatible,
    Gemini,
    /// 阿里云 DashScope 原生协议（非 OpenAI 兼容端点）。
    DashScope,
}

/// 统一的 Provider 抽象：发送 + 流式两条路径。
#[async_trait]
pub trait Provider: Send + Sync {
    /// 发送一次请求，返回完整响应。
    ///
    /// `on_retry` 为重试进度监听器，不需要时传 `None`。
    async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse>;

    /// 发送一次流式请求，返回事件流。
    ///
    /// `on_retry` 为重试进度监听器，不需要时传 `None`。
    async fn stream_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream>;

    /// provider 类型。
    fn kind(&self) -> ProviderKind;

    /// 指定模型的能力集合（按模型名启发式推断）。
    ///
    /// 用户手动编辑的能力存储在数据层（`providers.models[].capabilities`，见
    /// `ProviderModel::effective_capabilities`），本方法仅承担静态推断兜底；
    /// 动态 `/models` 探测见 [`Provider::fetch_capabilities`]。
    fn capabilities(&self, model: &str) -> ModelCapabilities {
        capabilities_for(model)
    }

    /// 通过 provider 元数据接口（如 `GET /models`）动态探测模型能力。
    ///
    /// 默认返回 `None`（不支持动态探测），由静态 `capabilities` 兜底。
    /// 实现方在接口不可用时应返回 `None`，调用方回退到静态推断。
    /// 这是对静态启发式的**可选补充**，不改变"静态为主"的设计。
    async fn fetch_capabilities(&self, _model: &str) -> Option<ModelCapabilities> {
        None
    }
}

/// Provider 模型列表能力。
///
/// 放在独立 trait 而不是 [`Provider`] 本身：模型列表职责与聊天解耦，且使用
/// `#[async_trait]` 以保持 dyn 兼容，供 [`create_model_source`](crate::model_sources::create_model_source)
/// 统一以 `Box<dyn ModelListProvider>` 返回。
///
/// ava-providers 中不同供应商应当**独立实现本 trait**：
/// - DashScopeSource 解析原生 `/api/v1/models`（分页 + IG/VG/TTS/ASR 能力）
/// - OpenAiModelSource 解析标准 `/v1/models` JSON
/// - MiniMaxModelSource 解析 MiniMax 自有接口（+ 官方创作模型常量表）
///
/// 最终统一产出 `Vec<ModelEntry>`，并保留供应商价格等原始字段。
#[async_trait]
pub trait ModelListProvider: Send + Sync {
    async fn list_models(&self) -> Vec<ModelEntry>;
}

/// 按模型名路由到对应 Provider 的注册表。
#[derive(Default)]
pub struct ProviderRegistry {
    /// 模型前缀 → provider 实例。
    entries: Vec<(String, Box<dyn Provider>)>,
    /// 兜底 provider。
    fallback: Option<Box<dyn Provider>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册模型前缀路由。
    pub fn register(&mut self, model_prefix: impl Into<String>, provider: Box<dyn Provider>) {
        self.entries.push((model_prefix.into(), provider));
    }

    /// 设置兜底 provider（无前缀匹配时使用）。
    pub fn set_fallback(&mut self, provider: Box<dyn Provider>) {
        self.fallback = Some(provider);
    }

    /// 根据模型名解析出 provider。
    pub fn resolve(&self, model: &str) -> Option<&dyn Provider> {
        for (prefix, provider) in &self.entries {
            if model.starts_with(prefix.as_str()) {
                return Some(provider.as_ref());
            }
        }
        self.fallback.as_deref()
    }
}

/// 便捷：把一个 Provider 包装成 trait object。
pub fn boxed<P: Provider + 'static>(provider: P) -> Box<dyn Provider> {
    Box::new(provider)
}

/// 便捷：注册表构造器。
pub struct RegistryBuilder {
    registry: ProviderRegistry,
}

impl RegistryBuilder {
    pub fn new() -> Self {
        Self { registry: ProviderRegistry::new() }
    }

    pub fn register(mut self, prefix: impl Into<String>, provider: Box<dyn Provider>) -> Self {
        self.registry.register(prefix, provider);
        self
    }

    pub fn fallback(mut self, provider: Box<dyn Provider>) -> Self {
        self.registry.set_fallback(provider);
        self
    }

    pub fn build(self) -> ProviderRegistry {
        self.registry
    }
}

impl Default for RegistryBuilder {
    fn default() -> Self {
        Self::new()
    }
}
