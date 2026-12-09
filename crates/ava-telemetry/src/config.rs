//! `ava-telemetry` 初始化配置。

use serde::Deserialize;

/// 文件侧遥测配置（对应 `app-settings.json` 的 `telemetry` 分节，非敏感部分）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TelemetryFileConfig {
    /// 总开关。
    #[serde(default)]
    pub enabled: bool,
    /// OTLP HTTP base 端点（不含 signal 路径）。
    #[serde(default)]
    pub otlp_endpoint: String,
    /// 非敏感自定义头（认证头由密钥存储单独持有）。
    #[serde(default)]
    pub otlp_headers: Vec<(String, String)>,
    /// 采样率（0.0–1.0）。
    #[serde(default)]
    pub sample_ratio: Option<f64>,
}

/// 遥测初始化配置。
#[derive(Debug, Clone)]
pub struct Config {
    /// 服务名（作为 OTel Resource 的 `service.name`）。
    pub service_name: String,
    /// OTLP HTTP 端点；`None` 表示关闭 OTLP 导出（仅本地日志 + no-op provider）。
    pub otlp_endpoint: Option<String>,
    /// OTLP 认证头（如 `Authorization: Basic ...`）。
    pub otlp_headers: Vec<(String, String)>,
    /// 采样率（0.0–1.0）。
    pub sample_ratio: f64,
    /// 是否启用遥测（总开关）。为 `false` 时仅保留本地 fmt 日志。
    pub enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            service_name: "ava-server".into(),
            otlp_endpoint: None,
            otlp_headers: Vec::new(),
            sample_ratio: 1.0,
            enabled: false,
        }
    }
}

impl Config {
    /// 从环境变量构造默认配置。
    ///
    /// - `AVA_OTLP_ENDPOINT`：OTLP HTTP 端点，缺省关闭。
    /// - `AVA_OTLP_HEADERS`：逗号分隔的 `key:value` 认证头。
    /// - `AVA_TELEMETRY_SAMPLE_RATIO`：采样率。
    /// - `AVA_TELEMETRY_ENABLED`：总开关（`1`/`true` 开启）。
    pub fn from_env() -> Self {
        Self::from_env_and_file(None)
    }

    /// 从环境变量与文件分节合成配置（优先级：env 显式值 > 文件值 > 缺省关闭）。
    ///
    /// env 视为部署级显式覆盖；文件侧来自 `app-settings.json` 的 `telemetry`
    /// 分节（桌面用户经设置页写入），认证头由调用方注入文件配置的 headers。
    pub fn from_env_and_file(file: Option<TelemetryFileConfig>) -> Self {
        let endpoint = std::env::var("AVA_OTLP_ENDPOINT").ok().filter(|s| !s.is_empty());
        let headers = std::env::var("AVA_OTLP_HEADERS")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|headers| parse_header_pairs(&headers));
        let sample_ratio = std::env::var("AVA_TELEMETRY_SAMPLE_RATIO")
            .ok()
            .and_then(|r| r.parse::<f64>().ok())
            .map(|v| v.clamp(0.0, 1.0));
        let enabled = std::env::var("AVA_TELEMETRY_ENABLED")
            .ok()
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self::merge(
            EnvOverrides { endpoint, headers, sample_ratio, enabled },
            file.as_ref(),
        )
    }

    /// 纯合并逻辑：env 显式覆盖（`Some` 即显式）与文件分节合成最终配置。
    fn merge(env: EnvOverrides, file: Option<&TelemetryFileConfig>) -> Self {
        let endpoint = env
            .endpoint
            .or_else(|| file.map(|f| f.otlp_endpoint.clone()).filter(|s| !s.is_empty()));
        let headers = env.headers.unwrap_or_else(|| {
            file.map(|f| f.otlp_headers.clone()).unwrap_or_default()
        });
        let sample_ratio = env
            .sample_ratio
            .or(file.and_then(|f| f.sample_ratio))
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let enabled = env.enabled.unwrap_or_else(|| file.is_some_and(|f| f.enabled));
        Self {
            service_name: "ava-server".into(),
            otlp_endpoint: endpoint,
            otlp_headers: headers,
            sample_ratio,
            enabled,
        }
    }
}

/// env 显式覆盖集（`None` 表示变量未设置，交由文件侧或缺省）。
#[derive(Debug, Default)]
struct EnvOverrides {
    endpoint: Option<String>,
    headers: Option<Vec<(String, String)>>,
    sample_ratio: Option<f64>,
    enabled: Option<bool>,
}

/// 解析逗号分隔的 `key:value` 头对。
fn parse_header_pairs(headers: &str) -> Vec<(String, String)> {
    headers
        .split(',')
        .filter_map(|pair| {
            let mut it = pair.splitn(2, ':');
            match (it.next(), it.next()) {
                (Some(k), Some(v)) => Some((k.trim().to_string(), v.trim().to_string())),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
