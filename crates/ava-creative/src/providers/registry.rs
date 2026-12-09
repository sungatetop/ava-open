//! 创作 Provider 注册：按供应商 **`name`**（即配置 `id`）构造具体 Provider 实例。
//!
//! 云端厂商的请求端点已**固定**，构造时不取用配置里的 `provider_type`，仅注入
//! 密钥（`api_key`）。

use std::sync::Arc;

use super::super::provider::CreativeProvider;
use super::super::types::CreativeProviderConfig;
use super::aliyun::AliyunProvider;
use super::minimax::MiniMaxProvider;
use super::openai::OpenAIProvider;
use super::volcengine::VolcEngineProvider;

/// 各创作供应商固定的请求端点。
const DASHSCOPE: &str = "https://dashscope.aliyuncs.com/api/v1";
const OPENAI: &str = "https://api.openai.com/v1";
const MINIMAX: &str = "https://api.minimaxi.com/v1";
const KIMI: &str = "https://api.moonshot.cn/v1";
const ARK: &str = "https://ark.cn-beijing.volces.com/api/v3";

/// 按供应商 `name`（配置 `id`）解析固定端点；未知名称回退 OpenAI 兼容。
fn fixed_base_url(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "dashscope" => DASHSCOPE,
        "openai" | "openai_compat" => OPENAI,
        "minimax" => MINIMAX,
        "moonshot" => KIMI,
        "volcengine" => ARK,
        _ => OPENAI,
    }
}

/// 按供应商配置（`id` = `name`）构造具体 Provider 实例；端点固定，仅取密钥。
pub fn build_provider(config: &CreativeProviderConfig) -> Arc<dyn CreativeProvider> {
    let name = config.id.as_str();
    let id = config.id.clone();
    let api_key = config.api_key.clone();
    let base_url = fixed_base_url(name);
    match name.to_ascii_lowercase().as_str() {
        "dashscope" => Arc::new(AliyunProvider {
            id,
            api_key,
            base_url: base_url.to_string(),
        }),
        "moonshot" => Arc::new(OpenAIProvider {
            id,
            api_key,
            base_url: base_url.to_string(),
        }),
        "openai" | "openai_compat" => Arc::new(OpenAIProvider {
            id,
            api_key,
            base_url: base_url.to_string(),
        }),
        "minimax" => Arc::new(MiniMaxProvider::new(
            id,
            api_key,
            base_url.to_string(),
        )),
        "volcengine" => Arc::new(VolcEngineProvider::new(
            id,
            api_key,
            base_url.to_string(),
        )),
        // 未知 `name` 回退到 OpenAI 兼容。
        _ => Arc::new(OpenAIProvider {
            id,
            api_key,
            base_url: base_url.to_string(),
        }),
    }
}
