//! `router` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_providers::ProviderKind;

fn router_with_index() -> ProviderRouter {
    let mut router = ProviderRouter::new();
    let rows = vec![
        row("qwen", "http://qwen.local/v1", None),
        row("local", "http://127.0.0.1/v1", None),
        row(
            "dashscope",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            None,
        ),
    ];
    let records = vec![
        record("qwen", "Qwen/Qwen3.5-122B-A10B"),
        record("local", "Qwen3.8-27B"),
        record("dashscope", "qwen3.5-plus"),
    ];
    router.rebuild_models_index("test", &records, &rows, |_, _| None);
    router
}

fn row(name: &str, base_url: &str, protocol: Option<&str>) -> super::super::ProviderRow {
    super::super::ProviderRow {
        name: name.to_string(),
        display_name: name.to_string(),
        base_url: base_url.to_string(),
        protocol: protocol.map(str::to_string),
        builtin: true,
    }
}

fn record(provider: &str, model_id: &str) -> super::super::ModelRecord {
    super::super::ModelRecord {
        id: format!("{provider}:{model_id}"),
        provider_name: provider.to_string(),
        model_id: model_id.to_string(),
        display_name: model_id.to_string(),
        base_url: None,
        protocol: None,
        kind: "chat".into(),
        entry: entry_from_input(provider, model_id.to_string(), None, None),
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

/// 断言解析失败且错误信息包含指定片段（`dyn Provider` 无 Debug，不能 unwrap_err）。
fn assert_resolve_err(router: &ProviderRouter, model: &str, needle: &str) {
    match router.resolve_arc_checked(model) {
        Ok(_) => panic!("应解析失败: {model}"),
        Err(err) => assert!(err.contains(needle), "实际错误: {err}"),
    }
}

/// 能力单源对照（P2-c-2）：能力查询与窗口查询对同一模型判定一致，
/// 且与 `effective_for` 直接判定相等。
#[test]
fn capability_and_window_queries_agree_on_effective_view() {
    let router = router_with_index();
    let entry = router
        .model_entry_any("local:Qwen3.8-27B")
        .expect("models 索引应命中 local:Qwen3.8-27B");
    let eff = ava_providers::capabilities::effective_for(&entry);
    // 能力查询路径 == 单源视图。
    assert_eq!(
        router.model_capabilities("local:Qwen3.8-27B"),
        Some(eff.clone())
    );
    assert_eq!(router.model_capabilities("Qwen3.8-27B"), Some(eff.clone()));
    // 窗口查询路径 == 单源视图窗口字段（>0 才生效）。
    assert_eq!(
        router.model_context_window("local:Qwen3.8-27B"),
        eff.context_window_input.filter(|w| *w > 0)
    );
}

#[test]
fn resolves_full_id() {
    let router = router_with_index();
    let provider = router
        .resolve_arc_checked("qwen:Qwen/Qwen3.5-122B-A10B")
        .expect("resolve full id");
    assert_eq!(provider.kind(), ProviderKind::OpenAiCompatible);
}

#[test]
fn resolves_unique_bare_name() {
    let router = router_with_index();
    router
        .resolve_arc_checked("Qwen3.8-27B")
        .expect("unique bare name resolves");
    router
        .resolve_arc_checked("qwen3.5-plus")
        .expect("unique bare name resolves");
}

#[test]
fn ambiguous_bare_name_errors() {
    let mut router = ProviderRouter::new();
    let rows = vec![
        row("a", "http://a.local/v1", None),
        row("b", "http://b.local/v1", None),
    ];
    let records = vec![record("a", "m"), record("b", "m")];
    router.rebuild_models_index("test", &records, &rows, |_, _| None);
    assert_resolve_err(&router, "m", "匹配到多个供应商");
}

#[test]
fn unknown_model_errors_without_default_fallback() {
    let router = router_with_index();
    assert_resolve_err(&router, "nosuch:whatever", "未找到模型");
}

#[test]
fn disabled_model_errors() {
    let mut router = ProviderRouter::new();
    let rows = vec![row("p", "http://p.local/v1", None)];
    let mut rec = record("p", "m");
    rec.enabled = false;
    router.rebuild_models_index("test", &[rec], &rows, |_, _| None);
    assert_resolve_err(&router, "p:m", "已停用");
}

#[test]
fn capabilities_prefer_models_index() {
    let router = router_with_index();
    // 索引命中（用户显式配置）。
    assert!(router
        .model_capabilities("Qwen/Qwen3.5-122B-A10B")
        .is_some());
    // 索引未命中返回 None，不做静态启发式兜底。
    assert!(router.model_capabilities("not-configured").is_none());
    assert_eq!(router.model_context_window("not-configured"), None);
}

#[test]
fn dispatch_builds_provider_per_effective_protocol() {
    let mut router = ProviderRouter::new();
    let rows = vec![
        row("openai", "http://o.local/v1", None),
        row(
            "dashscope",
            "https://dashscope.aliyuncs.com/api/v1",
            Some("dashscope"),
        ),
        row(
            "gemini",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            Some("gemini"),
        ),
        row(
            "anthropic",
            "https://api.anthropic.com/v1",
            Some("anthropic"),
        ),
    ];
    let records = vec![
        record("openai", "gpt-4o"),
        record("dashscope", "qwen-max"),
        record("gemini", "gemini-2.5-flash"),
        record("anthropic", "claude-sonnet-4-5"),
    ];
    router.rebuild_models_index("test", &records, &rows, |_, _| None);
    assert_eq!(
        router.resolve_arc_checked("openai:gpt-4o").unwrap().kind(),
        ProviderKind::OpenAiCompatible
    );
    assert_eq!(
        router
            .resolve_arc_checked("dashscope:qwen-max")
            .unwrap()
            .kind(),
        ProviderKind::DashScope
    );
    assert_eq!(
        router
            .resolve_arc_checked("gemini:gemini-2.5-flash")
            .unwrap()
            .kind(),
        ProviderKind::Gemini
    );
    assert_eq!(
        router
            .resolve_arc_checked("anthropic:claude-sonnet-4-5")
            .unwrap()
            .kind(),
        ProviderKind::Anthropic
    );
}

#[test]
fn dispatch_unknown_protocol_errors() {
    let mut router = ProviderRouter::new();
    let rows = vec![row("weird", "http://w.local", Some("grpc"))];
    router.rebuild_models_index("test", &[record("weird", "m1")], &rows, |_, _| None);
    assert_resolve_err(&router, "weird:m1", "暂不支持");
}

#[test]
fn set_default_model_roundtrip() {
    let mut router = ProviderRouter::new();
    assert_eq!(router.default_model(), None);
    router.set_default_model("p:m".into());
    assert_eq!(router.default_model(), Some("p:m"));
}

#[test]
fn register_openai_route_injects_prebuilt_instance() {
    let mut router = ProviderRouter::new();
    router.register_openai_route(
        "acp",
        "local-model",
        "http://127.0.0.1:9/v1",
        build_openai_provider(
            &ProviderConfig {
                name: "acp".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
            },
            None,
        ),
    );
    let resolved = router.resolve_arc_checked("acp:local-model").unwrap();
    assert_eq!(resolved.kind(), ProviderKind::OpenAiCompatible);
    // 注入条目参与能力查表。
    assert!(router.model_capabilities("acp:local-model").is_some());
}
