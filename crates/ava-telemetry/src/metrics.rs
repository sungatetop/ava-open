//! 预定义指标。
//!
//! 通过 `opentelemetry::global::meter` 创建，业务层经本模块提供的句柄记录
//! token 用量、LLM 延迟、工具调用、会话轮数与错误计数等指标。

use opentelemetry::{KeyValue, global, metrics::Meter};

/// 指标命名空间前缀。
const NS: &str = "ava";

/// 全局 meter（service.name 由 init 时设置的 Resource 提供）。
fn meter() -> Meter {
    global::meter(NS)
}

/// 记录一次 LLM 调用的 token 用量与延迟。
///
/// `duration_ms` 为调用耗时（毫秒）；`model`/`provider` 作为 attribute 维度。
///
/// token usage 为 Histogram（GenAI semconv：单次调用分布 + 直方图桶），
/// duration 单位 s（semconv 规定 `gen_ai.client.operation.duration` 以秒计）。
pub fn record_llm_usage(
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cost_usd: f64,
    duration_ms: u64,
    model: &str,
    provider: &str,
) {
    let model_kv = KeyValue::new("gen_ai.request.model", model.to_string());
    let provider_kv = KeyValue::new("gen_ai.provider.name", provider.to_string());
    let base = [model_kv, provider_kv];
    let m = meter();
    let token_histogram = m
        .u64_histogram("gen_ai.client.token.usage")
        .with_description("LLM token 用量（单次调用分布）")
        .with_unit("{token}")
        .build();
    token_histogram.record(
        input_tokens,
        &[base[0].clone(), base[1].clone(), KeyValue::new("gen_ai.token.type", "input")],
    );
    token_histogram.record(
        output_tokens,
        &[base[0].clone(), base[1].clone(), KeyValue::new("gen_ai.token.type", "output")],
    );
    if cached_tokens > 0 {
        token_histogram.record(
            cached_tokens,
            &[base[0].clone(), base[1].clone(), KeyValue::new("gen_ai.token.type", "cached")],
        );
    }
    m.f64_histogram("gen_ai.client.operation.duration")
        .with_description("LLM 调用延迟")
        .with_unit("s")
        .build()
        .record(duration_ms as f64 / 1000.0, &base);
    if cost_usd > 0.0 {
        m.f64_counter("gen_ai.client.operation.cost")
            .with_description("LLM 调用成本")
            .with_unit("USD")
            .build()
            .add(cost_usd, &base);
    }
}

/// 记录一次工具调用（成功或失败）。
pub fn record_tool_call(tool_name: &str, error: bool) {
    let attrs = [
        KeyValue::new("gen_ai.tool.name", tool_name.to_string()),
        KeyValue::new("ava.tool.error", error.to_string()),
    ];
    meter()
        .u64_counter("ava.tool.invocations")
        .with_description("工具调用次数")
        .with_unit("{call}")
        .build()
        .add(1, &attrs);
}

/// 记录一次会话轮（turn）开始。
///
/// `session_id` 仅入 trace 关联字段，不进指标维度——每会话一个时间序列
/// 的高基数风险（遥测差距报告 4.3 节第 5 条）。
pub fn record_turn(session_id: &str) {
    let _ = session_id;
    meter()
        .u64_counter("ava.session.turns")
        .with_description("会话轮数")
        .with_unit("{turn}")
        .build()
        .add(1, &[]);
}

/// 记录一次错误。
pub fn record_error(kind: &str) {
    meter()
        .u64_counter("ava.error.count")
        .with_description("错误计数")
        .with_unit("{error}")
        .build()
        .add(1, &[KeyValue::new("ava.error.kind", kind.to_string())]);
}
