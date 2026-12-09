//! `trace` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::{SdkTracerProvider, Tracer};
use tracing_subscriber::layer::SubscriberExt;

/// 构造带 OTel 桥接层的测试 subscriber（无 exporter：仅分配 SpanContext，不导出）。
fn test_subscriber() -> (SdkTracerProvider, impl tracing::Subscriber) {
    let provider = SdkTracerProvider::builder().build();
    let tracer: Tracer = provider.tracer("ava-telemetry-test");
    let subscriber = tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
    (provider, subscriber)
}

#[test]
fn capture_current_and_set_parent_round_trip() {
    let (_provider, subscriber) = test_subscriber();
    tracing::subscriber::with_default(subscriber, || {
        let root = tracing::info_span!("root");
        let _guard = root.enter();
        let anchor = SessionTraceAnchor::capture_current();
        drop(_guard);
        assert!(anchor.is_valid());
        // 子 span 启动前注入锚点父上下文：trace_id 贯通、parent = 锚点 span。
        let child = tracing::info_span!("child");
        anchor.set_parent_of(&child);
        let root_sc = root.context().span().span_context().clone();
        let child_sc = child.context().span().span_context().clone();
        assert_eq!(child_sc.trace_id(), root_sc.trace_id());
        // 同 trace + 不同 span_id：子 span 是锚点 trace 下的独立 span（set_parent 生效，
        // 否则无父 span 会拿到全新 trace_id）。
        assert_ne!(child_sc.span_id(), root_sc.span_id());
    });
}

#[test]
fn new_root_creates_independent_anchor() {
    let (_provider, subscriber) = test_subscriber();
    tracing::subscriber::with_default(subscriber, || {
        let anchor = SessionTraceAnchor::new_root("sess-1");
        assert!(anchor.is_valid());
        let child = tracing::info_span!("session.turn");
        anchor.set_parent_of(&child);
        let child_sc = child.context().span().span_context().clone();
        assert_eq!(child_sc.trace_id(), anchor.0.trace_id());
        assert_ne!(child_sc.span_id(), anchor.0.span_id());
    });
}

#[test]
fn capture_without_otel_layer_degrades_to_invalid_anchor() {
    // 无 otel 层（未配置 OTLP 的 no-op 场景）：捕获得到无效 SpanContext，
    // set_parent_of 自动跳过，行为与未接遥测一致。
    let anchor = SessionTraceAnchor::capture_current();
    assert!(!anchor.is_valid());
    let child = tracing::info_span!("child");
    anchor.set_parent_of(&child);
    assert!(!child.context().has_active_span());
}
