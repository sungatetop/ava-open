//! 遥测配置热更新：运行时免重启应用设置变更（开关 / 采样率 / 端点 / 认证 / 请求头）。
//!
//! - OTel 层经 `tracing_subscriber::reload` 包装，句柄存全局（[`STATE`]）：
//!   [`apply_config`] 重建 exporter/provider 后 `reload` 指向新 tracer，
//!   旧 provider flush 后关闭，新导出即时走新配置。
//! - 指标 instrument 由 [`crate::metrics`] 在记录时经 `global::meter()` 现场创建，
//!   全局 meter provider 切换后新记录自然走新通道。
//! - 失败语义：热更新失败时保持旧通道不变并返回 `Err`；落盘配置已由调用方保存，
//!   重启后按落盘值兜底生效。

use std::sync::{Mutex, OnceLock};

use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::Resource;
use tracing_subscriber::Registry;

use crate::config::Config;
use crate::init::{build_meter_provider, build_tracer_provider};

/// 类型擦除的 OTel 层（S 固定为 `Registry`，使 reload 句柄类型可命名、可存全局）。
pub(crate) type DynOtelLayer = Box<dyn tracing_subscriber::Layer<Registry> + Send + Sync>;

/// 可热更的 OTel 层：`None` 表示禁用导出（空层）。
pub(crate) type ReloadableOtel = Option<DynOtelLayer>;

/// OTel 层 reload 句柄。
pub(crate) type OtelHandle = tracing_subscriber::reload::Handle<ReloadableOtel, Registry>;

/// 全局遥测运行时状态（init 装配，[`apply_config`] 热更新读写）。
struct TelemetryState {
    otel_handle: OtelHandle,
    providers: Mutex<Providers>,
}

/// 当前生效的 provider 集合（`None` 表示该信号未启用导出）。
struct Providers {
    tracer: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    meter: Option<opentelemetry_sdk::metrics::SdkMeterProvider>,
}

static STATE: OnceLock<TelemetryState> = OnceLock::new();

/// init 装配完成后的注册点：存 reload 句柄与初始 provider。
pub(crate) fn register_state(
    otel_handle: OtelHandle,
    tracer: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    meter: Option<opentelemetry_sdk::metrics::SdkMeterProvider>,
) {
    let _ = STATE.set(TelemetryState {
        otel_handle,
        providers: Mutex::new(Providers { tracer, meter }),
    });
}

/// 免重启应用遥测配置。
///
/// 由 ava-server 设置端点在保存成功后调用。语义：
/// - 开启且有端点：重建 tracer/meter provider，OTel 层 reload 指向新 tracer；
/// - 关闭或无端点：OTel 层 reload 成空层，并 flush + 关闭既有 provider。
pub fn apply_config(cfg: &Config) -> Result<(), String> {
    let state = STATE
        .get()
        .ok_or_else(|| "telemetry 未初始化，无法热更新".to_string())?;
    let mut providers = state
        .providers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let otlp_enabled = cfg.enabled && cfg.otlp_endpoint.is_some();
    if !otlp_enabled {
        // 禁用：切回空层，并 flush + 关闭既有 provider，停止全部导出。
        state
            .otel_handle
            .reload(None)
            .map_err(|e| format!("reload otel layer: {e}"))?;
        if let Some(old) = providers.tracer.take() {
            shutdown_tracer_provider(old);
        }
        if let Some(old) = providers.meter.take() {
            shutdown_meter_provider(old);
        }
        return Ok(());
    }

    let endpoint = cfg.otlp_endpoint.as_deref().unwrap_or_default();
    let resource = Resource::builder()
        .with_service_name(cfg.service_name.clone())
        .build();

    // Traces：重建 provider 后 reload 指向新 tracer；旧 provider flush 后关闭。
    let tp = build_tracer_provider(endpoint, &cfg.otlp_headers, resource.clone(), cfg.sample_ratio)
        .map_err(|e| format!("重建 tracer provider 失败: {e}"))?;
    let tracer = tp.tracer("ava-telemetry");
    let layer: DynOtelLayer = Box::new(tracing_opentelemetry::layer().with_tracer(tracer));
    if let Err(e) = state.otel_handle.reload(Some(layer)) {
        // reload 失败（仅锁中毒时发生）：回收新建 provider，保持旧通道不变。
        shutdown_tracer_provider(tp);
        return Err(format!("reload otel layer: {e}"));
    }
    global::set_tracer_provider(tp.clone());
    if let Some(old) = providers.tracer.take() {
        shutdown_tracer_provider(old);
    }
    providers.tracer = Some(tp);

    // Metrics：重建 provider 并切换 global；`global::meter()` 每次记录时现场创建
    // instrument，切换后新记录自然走新通道。
    match build_meter_provider(endpoint, &cfg.otlp_headers, resource) {
        Ok(mp) => {
            global::set_meter_provider(mp.clone());
            if let Some(old) = providers.meter.take() {
                shutdown_meter_provider(old);
            }
            providers.meter = Some(mp);
        }
        Err(e) => {
            tracing::warn!(error = %e, "重建 meter provider 失败；指标继续走旧通道");
        }
    }
    Ok(())
}

/// 进程退出时 flush 并关闭全部 provider（幂等）。
pub(crate) fn shutdown_all() {
    let Some(state) = STATE.get() else {
        return;
    };
    let mut providers = state
        .providers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(tp) = providers.tracer.take() {
        shutdown_tracer_provider(tp);
    }
    if let Some(mp) = providers.meter.take() {
        shutdown_meter_provider(mp);
    }
}

/// flush 并关闭 tracer provider（`AlreadyShutdown` 视为正常）。
fn shutdown_tracer_provider(tp: opentelemetry_sdk::trace::SdkTracerProvider) {
    if let Err(e) = tp.shutdown() {
        if !matches!(e, opentelemetry_sdk::error::OTelSdkError::AlreadyShutdown) {
            tracing::warn!(error = %e, "opentelemetry tracer provider shutdown failed");
        }
    }
}

/// flush 并关闭 meter provider（`AlreadyShutdown` 视为正常）。
fn shutdown_meter_provider(mp: opentelemetry_sdk::metrics::SdkMeterProvider) {
    if let Err(e) = mp.shutdown() {
        if !matches!(e, opentelemetry_sdk::error::OTelSdkError::AlreadyShutdown) {
            tracing::warn!(error = %e, "opentelemetry meter provider shutdown failed");
        }
    }
}

/// 认证值自动补 Bearer 前缀：`authorization` 头未带 scheme（`Basic `/`Bearer `）时
/// 自动补 `Bearer `，其余头原样保留。UI 仅收集 API Token，前缀由装配侧统一添加。
pub(crate) fn with_bearer(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| {
            let schemed = {
                let lower = v.to_ascii_lowercase();
                lower.starts_with("bearer ") || lower.starts_with("basic ")
            };
            if k.eq_ignore_ascii_case("authorization") && !schemed && !v.is_empty() {
                (k.clone(), format!("Bearer {v}"))
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "reload_tests.rs"]
mod tests;
