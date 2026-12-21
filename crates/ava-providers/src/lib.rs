//! # ava-providers
//!
//! 通用 LLM Provider 抽象层。
//!
//! 设计要点：
//! - **自包含、通用**：所有配置（base_url / api_key / model）由调用方显式传入，
//!   **不从环境变量读取**，不依赖任何 `runtime` / `telemetry` / 会话类型。
//! - 提供统一的 [`Provider`] trait（发送 / 流式两条路径），以及
//!   Anthropic Messages 与 OpenAI Chat Completions 两种线协议实现。
//! - 请求/响应使用本 crate 自持的 [`MessageRequest`] / [`MessageResponse`] /
//!   [`StreamEvent`] 类型，跨 crate 仅以 serde_json 交换，保持模块自足。
//! - **[`models`]（统一模型信息层）**：统一 `ModelEntry` / `ModelPrice` 数据模型与
//!   跨供应商共享的纯函数（derive_kind / derive_task_abilities / extract_tokens /
//!   extract_prices / build_entry）。各供应商各自实现**针对自己的模型请求接口**，
//!   复用这些纯函数把响应归一化为统一 `ModelEntry`。
//! - **[`model_sources`]（模型源分发）**：`ModelSyncSource` 配置快照与
//!   `create_model_source` 供应商分发，以及 `is_known_creative_vendor` /
//!   `model_source_base_url`。
//!   细粒度创作任务类型（`CreativeTaskType`）迁移回 `ava-creative`，由
//!   `ModelEntry.task_abilities` 直接承载（不再二次派生）。

pub mod capabilities;
pub mod deepseek;
pub mod discovery;
pub mod error;
pub mod kimi;
pub mod minimax;
pub mod models;
pub mod model_sources;
pub mod provider;
pub mod salvage;
pub mod sse;
pub mod transport;
pub mod types;
pub mod volcengine;
pub mod zhipu;

pub mod anthropic;
pub mod dashscope;
pub mod gemini;
pub mod openai_compat;
pub mod vendors;

pub use capabilities::{capabilities_for, ModelCapabilities};
pub use discovery::{probe_openai_models, DiscoveryError};
pub use error::{ApiError, Result};
pub use model_sources::{
    create_model_source, is_known_creative_vendor, model_source_base_url, ModelSyncSource,
};
pub use models::{is_creative_kind, per_1k_token_prices, ModelEntry, ModelPrice};
pub use provider::{EventStream, ModelListProvider, Provider, ProviderKind, ProviderRegistry};
pub use transport::{
    body_scale_tokens, first_byte_timeout, first_byte_timeout_with, RetryListener, RetryNotice,
    FIRST_BYTE_TIMEOUT_MIN, STREAM_IDLE_TIMEOUT,
};
pub use types::{
    ContentBlock, ContentBlockDelta, InputContentBlock, InputMessage, MessageRequest,
    MessageResponse, ReasoningEffort, Role, StreamEvent, ThinkingConfig, ThinkingFormat, ThinkingKind, ToolCall,
    ToolDefinition, ToolResultContentBlock, Usage, data_url_text, file_attachment_note,
    file_reference_path, parse_data_url,
};

pub use dashscope::{DashScopeChatClient, DashScopeSource};
pub use deepseek::DeepSeekModelSource;
pub use kimi::KimiModelSource;
pub use minimax::MiniMaxModelSource;
pub use openai_compat::OpenAiModelSource;
pub use volcengine::VolcEngineModelSource;
pub use zhipu::ZhiPuModelSource;
pub use anthropic::AnthropicModelSource;
pub use gemini::GeminiModelSource;
