//! `backend` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::MutexGuard;

use super::*;

struct Dummy;
impl ObserverBackend for Dummy {
    fn name(&self) -> &'static str {
        "dummy"
    }
    fn analyze(
        &self,
        _o: &[SkillObservation],
        _c: &ObserverBackendContext,
    ) -> Vec<InstinctCandidate> {
        vec![]
    }
}

/// 后端注册表是进程级全局单例：并行测试共用它，任一方 `reset` 都会清掉另一方的
/// 注册结果（曾导致 `active_backend_name()` 偶发为 `None`）。用测试内互斥串行，
/// 与实现零耦合（不改生产代码）。
static REGISTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

fn setup() -> MutexGuard<'static, ()> {
    let guard = REGISTRY_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reset_observer_backends_for_test();
    register_observer_backend(Box::new(Dummy));
    guard
}

#[test]
fn register_and_list() {
    let _guard = setup();
    let names = list_observer_backends();
    assert!(names.contains(&"dummy"));
    assert_eq!(active_backend_name(), Some("dummy".to_string()));
}

#[test]
fn analyze_empty_ok() {
    let _guard = setup();
    let obs: Vec<SkillObservation> = vec![];
    let ctx = ObserverBackendContext::default();
    let out = analyze_with_active_backend(&obs, &ctx).unwrap();
    assert!(out.is_empty());
}

#[test]
fn unknown_backend_errors() {
    let _guard = setup();
    assert!(set_active_observer_backend("nope").is_err());
}
