//! `runtime_ports` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use ava_harness::{LoopConfig, ProviderResolver};
use ava_providers::{
    ModelCapabilities, ReasoningEffort, ThinkingConfig, ThinkingFormat, ThinkingKind,
};

use crate::assembly::provider::ResolvedProvider;
use crate::assembly::test_support::FakeProvider;
use crate::assembly::{basic_convert_to_llm, runtime_ports::*};
use crate::providers::router::entry_from_input;
use crate::providers::{ModelRecord, ProviderRouter};

/// 构造 models 表记录（裸名索引解析用）。
fn index_record(provider: &str, model: &str, vision: bool) -> ModelRecord {
    let mut entry = entry_from_input(provider, model.to_string(), None, None);
    if let Some(caps) = entry.capabilities.as_mut() {
        caps.vision = vision;
    }
    ModelRecord {
        id: format!("{provider}:{model}"),
        provider_name: provider.to_string(),
        model_id: model.to_string(),
        display_name: model.to_string(),
        base_url: None,
        protocol: None,
        kind: "chat".into(),
        entry,
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

fn registered_router(provider: &str, model: &str, vision: bool) -> ProviderRouter {
    let mut router = ProviderRouter::new();
    router.register_route_model(
        index_record(provider, model, vision),
        Arc::new(FakeProvider { vision }),
    );
    router
}

#[test]
fn resolved_model_carries_stream_bare_name_and_capabilities() {
    let resolved = ResolvedProvider {
        provider: Arc::new(FakeProvider { vision: true }),
        provider_name: "prov-a".into(),
        bare_model: "model-a".into(),
        vision: true,
        capabilities: Some(ModelCapabilities {
            vision: true,
            ..ModelCapabilities::default()
        }),
    };
    let model = resolved_model(&resolved);
    // 裸名 / 视觉取自解析产物，不重新推断；llm 流已构造（强引用可计数）。
    assert_eq!(model.bare_model, "model-a");
    assert!(model.vision);
    assert_eq!(model.capabilities.as_ref().map(|c| c.vision), Some(true));
    assert!(Arc::strong_count(&model.llm) >= 1);
}

#[test]
fn facade_parts_round_trips_every_loop_config_field() {
    let mut config = LoopConfig::new("prov-a:model-a", basic_convert_to_llm());
    config.vision = false;
    config.max_tokens = 4096;
    config.stream_usage = false;
    config.temperature = Some(0.5);
    config.top_p = Some(0.9);
    config.top_k = Some(40);
    config.tool_execution = ava_harness::ToolExecutionMode::Sequential;
    config.max_tool_steps = Some(7);
    config.thinking = Some(ThinkingConfig {
        kind: ThinkingKind::Enabled,
    });
    config.reasoning_effort = Some(ReasoningEffort::High);
    config.reasoning_efforts = Some(BTreeMap::from([(
        ReasoningEffort::High,
        "high".to_string(),
    )]));
    config.thinking_format = Some(ThinkingFormat::Qwen);
    config.max_retries = 2;

    let FacadeParts {
        hooks: _hooks,
        overrides,
    } = facade_parts(config.clone());
    let mut reapplied = LoopConfig::new("", basic_convert_to_llm());
    overrides.apply(&mut reapplied);

    // 逐项往返：全部字段与宿主定型值一致（hooks 不经 overrides）。
    assert_eq!(reapplied.model, config.model);
    assert_eq!(reapplied.vision, config.vision);
    assert_eq!(reapplied.max_tokens, config.max_tokens);
    assert_eq!(reapplied.stream_usage, config.stream_usage);
    assert_eq!(reapplied.temperature, config.temperature);
    assert_eq!(reapplied.top_p, config.top_p);
    assert_eq!(reapplied.top_k, config.top_k);
    assert_eq!(reapplied.tool_execution, config.tool_execution);
    assert_eq!(reapplied.max_tool_steps, config.max_tool_steps);
    assert_eq!(
        reapplied.thinking.map(|t| t.kind),
        config.thinking.map(|t| t.kind)
    );
    assert_eq!(reapplied.reasoning_effort, config.reasoning_effort);
    assert_eq!(reapplied.reasoning_efforts, config.reasoning_efforts);
    assert_eq!(reapplied.thinking_format, config.thinking_format);
    assert_eq!(reapplied.max_retries, config.max_retries);
    assert!(reapplied.listeners.is_empty());
}

#[test]
fn router_resolver_resolves_requested_and_default_model() {
    let router = Arc::new(std::sync::Mutex::new(registered_router(
        "prov-a", "model-a", true,
    )));
    let resolver = RouterProviderResolver::new(Arc::clone(&router), None, "prov-a:model-a");

    let requested = resolver.resolve(Some("prov-a:model-a")).expect("resolve");
    assert_eq!(requested.bare_model, "model-a");
    assert!(requested.vision);

    let default = resolver.resolve(None).expect("resolve default");
    assert_eq!(default.bare_model, "model-a");
}

#[test]
fn router_resolver_reports_unknown_model() {
    let router = Arc::new(std::sync::Mutex::new(registered_router(
        "prov-a", "model-a", true,
    )));
    let resolver = RouterProviderResolver::new(router, None, "prov-a:model-a");
    let err = resolver
        .resolve(Some("prov-a:missing"))
        .err()
        .expect("should fail");
    assert!(err.contains("Provider"), "实际错误: {err}");
}
