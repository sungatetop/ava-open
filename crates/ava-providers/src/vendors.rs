//! OpenAI 兼容厂商预设。
//!
//! 这些厂商都走 OpenAI Chat Completions 线协议，仅 base_url / 默认模型不同。
//! 配置全部显式传入，**不读环境变量**。

use crate::openai_compat::{OpenAiClient, OpenAiConfig};

/// 一个 OpenAI 兼容厂商的预设。
#[derive(Debug, Clone)]
pub struct VendorPreset {
    pub name: &'static str,
    pub title: &'static str,
    pub base_url: &'static str,
    pub recommended_model: &'static str,
}

/// 内置厂商预设列表。
pub const VENDORS: &[VendorPreset] = &[
    VendorPreset {
        name: "deepseek",
        title: "DeepSeek",
        base_url: "https://api.deepseek.com",
        recommended_model: "deepseek-v4-flash",
    },
    VendorPreset {
        name: "dashscope",
        title: "DashScope",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        recommended_model: "qwen-plus",
    },
    VendorPreset {
        name: "zai",
        title: "Z AI (GLM)",
        base_url: "https://api.z.ai/api/paas/v4",
        recommended_model: "glm-4.5",
    },
    VendorPreset {
        name: "moonshot",
        title: "Moonshot AI (Kimi)",
        base_url: "https://api.moonshot.cn/v1",
        recommended_model: "kimi-k2.5",
    },
    VendorPreset {
        name: "minimax",
        title: "MiniMax",
        base_url: "https://api.minimaxi.com/v1",
        recommended_model: "MiniMax-M2.5",
    },
    VendorPreset {
        name: "dashscope-intl",
        title: "DashScope-Intl",
        base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        recommended_model: "qwen3-max",
    },
    VendorPreset {
        name: "xai",
        title: "xAI (Grok)",
        base_url: "https://api.x.ai/v1",
        recommended_model: "grok-4",
    },
    VendorPreset {
        name: "mistral",
        title: "Mistral",
        base_url: "https://api.mistral.ai/v1",
        recommended_model: "mistral-large-latest",
    },
    VendorPreset {
        name: "openrouter",
        title: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        recommended_model: "z-ai/glm-4.5",
    },
    VendorPreset {
        name: "together",
        title: "Together AI",
        base_url: "https://api.together.xyz/v1",
        recommended_model: "zai-org/GLM-4.5",
    },
    VendorPreset {
        name: "fireworks",
        title: "Fireworks AI",
        base_url: "https://api.fireworks.ai/inference/v1",
        recommended_model: "accounts/fireworks/models/glm-4-5",
    },
];

/// 按名称查找厂商预设。
pub fn vendor_by_name(name: &str) -> Option<&'static VendorPreset> {
    VENDORS.iter().find(|v| v.name == name.to_ascii_lowercase().as_str())
}

/// 便捷：用任意 base_url 构建 OpenAI 兼容客户端（自定义端点）。
pub fn build_custom_client(base_url: &str, api_key: Option<&str>) -> OpenAiClient {
    OpenAiClient::new(OpenAiConfig::new(
        base_url,
        api_key.map(ToOwned::to_owned),
    ))
}

/// 便捷：Ollama 本地端点（无鉴权，URL 自动补 /v1）。
pub fn build_ollama_client(base_url: &str) -> OpenAiClient {
    let base = base_url.trim_end_matches('/');
    let base = if base.ends_with("/v1") { base.to_string() } else { format!("{base}/v1") };
    OpenAiClient::new(OpenAiConfig::new(base, None))
}

#[cfg(test)]
#[path = "vendors_tests.rs"]
mod tests;
