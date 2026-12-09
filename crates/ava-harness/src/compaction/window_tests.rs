//! `window` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn static_resolver_prefers_explicit_over_static() {
    let resolver = StaticWindowResolver;
    // 显式配置（宿主 DB 能力覆盖）最高优先：静态表命中也以显式为准。
    let res = resolver.resolve("claude-opus-4-8", Some(131_072));
    assert_eq!(
        res,
        WindowResolution { window: 131_072, source: WindowSource::Explicit }
    );
    // 0 视为未配置，不当作显式值。
    let res = resolver.resolve("claude-opus-4-8", Some(0));
    assert_eq!(res.source, WindowSource::StaticTable);
    assert_eq!(res.window, 200_000);
}

#[test]
fn static_resolver_static_table_hit_and_bare_name() {
    let resolver = StaticWindowResolver;
    // 完整路由 ID 命中。
    let res = resolver.resolve("zai:glm-5.2", None);
    assert_eq!(
        res,
        WindowResolution { window: 128_000, source: WindowSource::StaticTable }
    );
    // 裸模型名命中。
    let res = resolver.resolve("glm-5.2", None);
    assert_eq!(res.source, WindowSource::StaticTable);
    assert_eq!(res.window, 128_000);
}

#[test]
fn static_resolver_explicit_always_wins() {
    let resolver = StaticWindowResolver;
    // 显式优先语义不变（ava 是产品，配置漂移由告警暴露而非拒绝运行）。
    let res = resolver.resolve("claude-opus-4-8", Some(1_000));
    assert_eq!(res, WindowResolution { window: 1_000, source: WindowSource::Explicit });
    // 差异在 2 倍以内：同样显式优先（行为一致）。
    let res = resolver.resolve("claude-opus-4-8", Some(100_000));
    assert_eq!(res, WindowResolution { window: 100_000, source: WindowSource::Explicit });
}

#[test]
fn static_resolver_default_is_fail_loud_source() {
    let resolver = StaticWindowResolver;
    // 未命中任何来源：Default 来源显式化（调用方据此 tracing 留痕），窗口取默认值。
    let res = resolver.resolve("Qwen3.8-27B", None);
    assert_eq!(
        res,
        WindowResolution { window: DEFAULT_CONTEXT_WINDOW, source: WindowSource::Default }
    );
}

#[test]
fn request_context_record_roundtrip_from_transcript_payload() {
    // append_request_context 落盘的 JSON payload（source = WindowSource 的
    // snake_case 序列化）可无损反序列化回 RequestContextRecord。
    let payload = serde_json::json!({
        "provider": "local",
        "model": "Qwen3.8-27B",
        "context_window": 131_072,
        "source": "explicit",
    });
    let record: RequestContextRecord =
        serde_json::from_value(payload).expect("payload 应可解析");
    assert_eq!(
        record,
        RequestContextRecord {
            provider: "local".into(),
            model: "Qwen3.8-27B".into(),
            context_window: 131_072,
            source: WindowSource::Explicit,
        }
    );
    assert_eq!(record.source.as_str(), "explicit");
}
