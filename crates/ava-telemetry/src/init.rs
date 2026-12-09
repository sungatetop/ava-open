//! 装配 subscriber 并管理 provider 生命周期。

use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::Resource;
use tracing_subscriber::layer::{Layer as _, SubscriberExt};
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Registry;

use crate::config::Config;
use crate::reload::{register_state, with_bearer, DynOtelLayer, OtelHandle, ReloadableOtel};

/// 初始化成功返回的句柄；进程退出时 flush 并 shutdown 所有 exporter。
///
/// provider 实例由 [`crate::reload`] 的全局状态持有（热更新共享），本句柄仅作为
/// 退出时 flush/shutdown 的触发器。
pub struct TelemetryGuard {
    _private: (),
}

impl TelemetryGuard {
    /// 显式 flush 并关闭所有 provider（幂等）。
    pub fn shutdown(&mut self) {
        crate::reload::shutdown_all();
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 装配 tracing subscriber 并返回 [`TelemetryGuard`]。
///
/// 当 `cfg.enabled` 为 `false` 或未配置 `otlp_endpoint` 时，仅安装本地 `fmt` 日志层，
/// 不创建任何 OTel exporter（no-op provider，开销可忽略）。
///
/// 日志信号始终经本地 `fmt` 层输出；OTLP 导出仅针对 traces 与 metrics。
/// OTel 层经 `reload` 包装：后续配置变更可经 [`crate::reload::apply_config`]
/// 免重启生效（设置页保存后调用）。
pub fn init(cfg: Config) -> TelemetryGuard {
    // fmt 日志层 filter（本地控制台输出，默认 info）。在用户 RUST_LOG 之上追加对
    // 第三方病态日志目标的压制：
    // - html5ever 的 tree_builder/tokenizer 在 DEBUG 级会逐 token 转义记录完整文本
    //   （含巨型 <style>/<script>）；
    // - selectors（scraper 底层）的 matching 在 DEBUG 级每次选择器匹配都把整棵
    //   ElementRef/DOM 树 Debug 进日志（1MB 页面单条约 1.5MB，一次解析数千条）。
    // 两者都会把 ~150ms 的解析拖长到数分钟（2026-10-14 实测：百度 SERP 963KB
    // 解析 195s，当时仅压制 html5ever；2026-10-16 复测 1.08MB 解析 174s，元凶为
    // selectors::matching，日志文件涨至 3.5GB）。EnvFilter 中目标级指令优先于
    // 全局级别，且同目标后写覆盖先写，因此该追加始终生效。
    let mut spec = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    spec.push_str(",html5ever=warn,selectors=warn");
    let fmt_filter = tracing_subscriber::EnvFilter::try_new(spec)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // OTel 层专用 filter：须放行 DEBUG 级 span（如 tower_http `http.request`），
    // 否则请求 span 全部被滤掉，exporter 无数据可导。采样决策由 Sampler 负责，
    // 这里仅做 target/level 门禁。
    let otel_filter = tracing_subscriber::EnvFilter::new("debug");

    let (initial_layer, tracer_provider, meter_provider) = build_otel(&cfg);
    let (otel_reload, otel_handle): (reload::Layer<ReloadableOtel, Registry>, OtelHandle) =
        reload::Layer::new(initial_layer);
    register_state(otel_handle, tracer_provider, meter_provider);

    tracing_subscriber::registry()
        // 两个层各自挂独立 filter（per-layer 过滤）：OTel 层用宽松 filter 保证
        // DEBUG span 可达；fmt 层用 env filter 控制控制台噪音。
        .with(otel_reload.with_filter(otel_filter))
        .with(fmt_filter)
        .with(tracing_subscriber::fmt::layer().with_target(true))
        .init();

    TelemetryGuard { _private: () }
}

/// 依据配置构建初始 OTel 层与 provider（开启且有端点时）；关闭时返回 `(None, None, None)`。
fn build_otel(
    cfg: &Config,
) -> (
    Option<DynOtelLayer>,
    Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    Option<opentelemetry_sdk::metrics::SdkMeterProvider>,
) {
    let otlp_enabled = cfg.enabled && cfg.otlp_endpoint.is_some();
    if !otlp_enabled {
        return (None, None, None);
    }
    let endpoint = cfg.otlp_endpoint.as_deref().unwrap_or_default();
    let resource = Resource::builder()
        .with_service_name(cfg.service_name.clone())
        .build();

    let mut tracer_provider = None;
    let mut meter_provider = None;
    let layer = match build_tracer_provider(endpoint, &cfg.otlp_headers, resource.clone(), cfg.sample_ratio)
    {
        Ok(tp) => {
            let tracer = tp.tracer("ava-telemetry");
            global::set_tracer_provider(tp.clone());
            tracer_provider = Some(tp);
            Some(Box::new(tracing_opentelemetry::layer().with_tracer(tracer)) as DynOtelLayer)
        }
        Err(e) => {
            tracing::warn!(error = %e, "failed to init opentelemetry tracer provider; skipping traces");
            None
        }
    };

    match build_meter_provider(endpoint, &cfg.otlp_headers, resource) {
        Ok(mp) => {
            global::set_meter_provider(mp.clone());
            meter_provider = Some(mp);
        }
        Err(e) => {
            tracing::warn!(error = %e, "failed to init opentelemetry meter provider; skipping metrics");
        }
    }
    (layer, tracer_provider, meter_provider)
}

pub(crate) fn build_tracer_provider(
    endpoint: &str,
    headers: &[(String, String)],
    resource: Resource,
    sample_ratio: f64,
) -> Result<opentelemetry_sdk::trace::SdkTracerProvider, Box<dyn std::error::Error + Send + Sync>> {
    use opentelemetry_otlp::WithExportConfig;
    use opentelemetry_otlp::WithHttpConfig;
    // 认证值自动补 Bearer 前缀（UI 仅收集 API Token；已带 scheme 的原样保留）。
    let headers = with_bearer(headers);
    // OTLP HTTP exporter 对 `with_endpoint` 提供的 URL 原样使用（不自动追加 signal path，
    // 见 opentelemetry-otlp `resolve_http_endpoint`）。此处显式追加 `/v1/traces`。
    let signal_endpoint = append_signal_path(endpoint, "/v1/traces");
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint)
        .with_headers(headers.iter().cloned().collect())
        .build()?;
    let sampler = if (sample_ratio - 1.0).abs() < f64::EPSILON {
        opentelemetry_sdk::trace::Sampler::AlwaysOn
    } else {
        opentelemetry_sdk::trace::Sampler::TraceIdRatioBased(sample_ratio)
    };
    Ok(opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_resource(resource)
        .with_sampler(sampler)
        .with_batch_exporter(exporter)
        .build())
}

pub(crate) fn build_meter_provider(
    endpoint: &str,
    headers: &[(String, String)],
    resource: Resource,
) -> Result<opentelemetry_sdk::metrics::SdkMeterProvider, Box<dyn std::error::Error + Send + Sync>> {
    use opentelemetry_otlp::WithExportConfig;
    use opentelemetry_otlp::WithHttpConfig;
    let headers = with_bearer(headers);
    let signal_endpoint = append_signal_path(endpoint, "/v1/metrics");
    let exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint)
        .with_headers(headers.iter().cloned().collect())
        .build()?;
    Ok(opentelemetry_sdk::metrics::SdkMeterProvider::builder()
        .with_resource(resource)
        .with_periodic_exporter(exporter)
        .build())
}

/// 将 OTLP signal 路径追加到 base endpoint（处理斜杠边界）。
fn append_signal_path(endpoint: &str, path: &str) -> String {
    if endpoint.ends_with('/') {
        format!("{endpoint}{}", path.trim_start_matches('/'))
    } else {
        format!("{endpoint}{path}")
    }
}
