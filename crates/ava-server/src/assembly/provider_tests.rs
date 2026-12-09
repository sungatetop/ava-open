//! `provider` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::assembly::test_support::FakeProvider;
use crate::providers::router::entry_from_input;
use crate::providers::router::IndexKeyFn;

fn register(router: &mut ProviderRouter, name: &str, model: &str, vision: bool) {
    // 单条模型路由注入自建实例（v14 后无前缀兜底，resolve 只查 models 索引）。
    // P2-c-2 能力单源后 vision 由条目显式能力决定：同步写入 capabilities，
    // FakeProvider.vision 仅作无条目时的静态回退对照。
    let mut record = index_record(name, model);
    if let Some(caps) = record.entry.capabilities.as_mut() {
        caps.vision = vision;
    }
    router.register_route_model(record, Arc::new(FakeProvider { vision }));
}

/// 构造 models 表记录（裸名索引解析用）。
fn index_record(provider: &str, model: &str) -> crate::providers::ModelRecord {
    crate::providers::ModelRecord {
        id: format!("{provider}:{model}"),
        provider_name: provider.to_string(),
        model_id: model.to_string(),
        display_name: model.to_string(),
        base_url: None,
        protocol: None,
        kind: "chat".into(),
        entry: entry_from_input(provider, model.to_string(), None, None),
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

#[test]
fn resolve_prefers_requested_model_over_default() {
    let mut router = ProviderRouter::new();
    register(&mut router, "prov-a", "model-a", false);
    register(&mut router, "prov-b", "model-b", true);
    let resolved = resolve(
        &Mutex::new(router),
        None,
        "prov-a:model-a",
        Some("prov-b:model-b"),
    )
    .expect("resolve");
    // 优先解析请求模型 prov-b（vision=true 为该 provider 独有标志），裸名剥掉前缀。
    assert!(resolved.vision);
    assert_eq!(resolved.bare_model, "model-b");
}

#[test]
fn resolve_hits_models_index() {
    let mut router = ProviderRouter::new();
    register(&mut router, "prov-a", "model-a", false);
    register(&mut router, "prov-b", "model-b", true);
    router.rebuild_models_index(
        "test",
        &[
            index_record("prov-a", "model-a"),
            index_record("prov-b", "model-b"),
        ],
        &[],
        |_, _| None,
    );
    let resolved = resolve(
        &Mutex::new(router),
        None,
        "prov-a:model-a",
        Some("model-a"),
    )
    .expect("resolve");
    // 裸模型名经 models 表索引唯一命中 prov-a（vision=false）。
    assert!(!resolved.vision);
    assert_eq!(resolved.bare_model, "model-a");
}

#[test]
fn resolve_unknown_model_errors_without_default_fallback() {
    let mut router = ProviderRouter::new();
    register(&mut router, "prov-a", "model-a", true);
    router.rebuild_models_index("test", &[index_record("prov-a", "model-a")], &[], |_, _| None);
    // 未注册的裸模型名不再回退默认 provider，直接报错。
    let err = resolve(
        &Mutex::new(router),
        None,
        "prov-a:model-a",
        Some("whatever"),
    )
    .expect_err("should fail");
    assert!(err.contains("未找到模型"), "实际错误: {err}");
}

#[test]
fn resolve_none_uses_default_model() {
    let mut router = ProviderRouter::new();
    register(&mut router, "prov-a", "model-a", false);
    let resolved = resolve(&Mutex::new(router), None, "prov-a:model-a", None).expect("resolve");
    assert_eq!(resolved.bare_model, "model-a");
}

#[test]
fn resolve_errors_on_empty_router() {
    let err = resolve(&Mutex::new(ProviderRouter::new()), None, "prov-a:model-a", None)
        .expect_err("should fail");
    assert!(err.contains("无法解析"));
}

/// 请求分区与索引分区不一致且有数据源时，resolve 前懒重建（消除「启动期
/// 活跃身份 ≠ 请求身份」的 resolve 落空）。
#[test]
fn resolve_rebuilds_index_on_partition_mismatch() {
    let mut router = ProviderRouter::new();
    // 索引归属旧分区（空）。
    router.rebuild_models_index("stale", &[], &[], |_, _| None);
    // 数据源：请求分区 "fresh" 提供模型记录。
    router.set_index_source(Arc::new(|key: &str| {
        (key == "fresh").then(|| {
            (
                vec![index_record("prov-a", "model-a")],
                Vec::new(),
                Arc::new(|_: &str, _: &str| None) as IndexKeyFn,
            )
        })
    }));
    let resolved = resolve(
        &Mutex::new(router),
        Some("fresh"),
        "prov-a:model-a",
        None,
    )
    .expect("resolve after lazy rebuild");
    assert_eq!(resolved.bare_model, "model-a");
}

/// 分区一致时不重复重建（数据源不被再次调用）。
#[test]
fn resolve_skips_rebuild_when_partition_matches() {
    let mut router = ProviderRouter::new();
    router.rebuild_models_index("fresh", &[index_record("prov-a", "model-a")], &[], |_, _| None);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    router.set_index_source(Arc::new(move |_: &str| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        None
    }));
    let resolved = resolve(
        &Mutex::new(router),
        Some("fresh"),
        "prov-a:model-a",
        None,
    )
    .expect("resolve");
    assert_eq!(resolved.bare_model, "model-a");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn llm_stream_builds_from_resolved() {
    let mut router = ProviderRouter::new();
    register(&mut router, "prov-a", "model-a", false);
    let resolved = resolve(&Mutex::new(router), None, "prov-a:model-a", None).expect("resolve");
    let llm = llm_stream(&resolved);
    assert!(Arc::strong_count(&llm) >= 1);
}
