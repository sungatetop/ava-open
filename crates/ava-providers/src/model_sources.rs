//! 模型源构造与供应商分发（model_sources.rs）。
//!
//! 负责：
//! - [`ModelSyncSource`]：一次模型同步所需的供应商配置快照（纯数据）。
//! - [`create_model_source`]：按供应商 `name`（id）构造对应供应商的模型源实现
//!   （`Box<dyn ModelListProvider>`），**仅做分发，不承载各供应商的请求/解析逻辑**。
//! - [`is_known_creative_vendor`] / [`model_source_base_url`]：已知创作厂商判定与
//!   各供应商固定的模型同步端点。
//!
//! 各供应商「请求 + 解析 + 归一化」逻辑内聚在各自模块（`dashscope.rs` /
//! `openai_compat.rs` / `minimax.rs` / `kimi.rs` / `deepseek.rs` / `zhipu.rs` /
//! `gemini.rs` / `anthropic.rs`），
//! 通过各自的 `from_sync` 入口构造，本模块只做按 `name` 的分发。

use crate::provider::ModelListProvider;

/// 一次模型同步所需的供应商配置快照（纯数据，不依赖任何创作/会话类型）。
///
/// 创作供应商由 `name`（即 `id`，∈ 已知创作厂商集合）选择实现；各实现的请求端点
/// （base_url）在各自模块中**固定**，故本结构不再携带 `provider_type` / `base_url`，
/// 仅需 `api_key`（取 `provider:{name}` 密钥）。
#[derive(Debug, Clone)]
pub struct ModelSyncSource {
    /// 配置 id（即供应商 `name`：dashscope / openai / minimax …）。
    pub id: String,
    pub api_key: String,
}

/// 是否为已知创作供应商（按 `name` 判断，与 [`create_model_source`] 分发口径一致）。
pub fn is_known_creative_vendor(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "dashscope"
            | "openai"
            | "openai_compat"
            | "minimax"
            | "moonshot"
            | "deepseek"
            | "zhipu"
            | "zhipuai"
            | "glm"
            | "volcengine"
            | "gemini"
            | "anthropic"
    )
}

/// 返回某创作供应商固定的模型同步端点（base_url，与聊天 base_url 解耦）。
///
/// 供统一 `providers` 表落库时使用（创作侧不再配置 base_url）。
pub fn model_source_base_url(id: &str) -> Option<&'static str> {
    match id.to_ascii_lowercase().as_str() {
        "dashscope" => Some(crate::dashscope::DASHSCOPE_NATIVE),
        "openai" | "openai_compat" => Some(crate::openai_compat::DEFAULT_BASE_URL),
        "minimax" => Some(crate::minimax::MINIMAX_BASE_URL),
        "moonshot" => Some(crate::kimi::KIMI_BASE_URL),
        "deepseek" => Some(crate::deepseek::DEEPSEEK_BASE_URL),
        "zhipu" | "zhipuai" | "glm" => Some(crate::zhipu::ZHIPU_BASE_URL),
        "volcengine" => Some(crate::volcengine::VOLCENGINE_BASE_URL),
        "gemini" => Some(crate::gemini::DEFAULT_BASE_URL),
        "anthropic" => Some(crate::anthropic::DEFAULT_BASE_URL),
        _ => None,
    }
}

/// 按供应商 **`name`**（id）构造对应模型源实现。
///
/// 各供应商的请求端点（base_url）在各自模块中**固定**，仅注入 `api_key`
/// （取 `provider:{name}` 密钥）。分发到各供应商模块的 `from_sync` 入口（各自内聚
/// 「请求 + 解析 + 归一化」）。未知供应商返回 `None`，由调用方回退 OpenAI 兼容拉取。
pub fn create_model_source(source: &ModelSyncSource) -> Option<Box<dyn ModelListProvider>> {
    match source.id.to_ascii_lowercase().as_str() {
        "dashscope" => Some(Box::new(crate::dashscope::DashScopeSource::from_sync(
            source,
        ))),
        "openai" | "openai_compat" => Some(Box::new(
            crate::openai_compat::OpenAiModelSource::from_sync(source),
        )),
        "minimax" => Some(Box::new(crate::minimax::MiniMaxModelSource::from_sync(
            source,
        ))),
        "moonshot" => Some(Box::new(crate::kimi::KimiModelSource::from_sync(source))),
        "deepseek" => Some(Box::new(crate::deepseek::DeepSeekModelSource::from_sync(
            source,
        ))),
        "zhipu" | "zhipuai" | "glm" => Some(Box::new(crate::zhipu::ZhiPuModelSource::from_sync(
            source,
        ))),
        "volcengine" => Some(Box::new(
            crate::volcengine::VolcEngineModelSource::from_sync(source),
        )),
        "gemini" => Some(Box::new(crate::gemini::GeminiModelSource::from_sync(
            source,
        ))),
        "anthropic" => Some(Box::new(
            crate::anthropic::AnthropicModelSource::from_sync(source),
        )),
        _ => None,
    }
}
