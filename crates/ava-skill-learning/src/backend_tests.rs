//! `backend` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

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

fn setup() {
    reset_observer_backends_for_test();
    register_observer_backend(Box::new(Dummy));
}

#[test]
fn register_and_list() {
    setup();
    let names = list_observer_backends();
    assert!(names.contains(&"dummy"));
    assert_eq!(active_backend_name(), Some("dummy"));
}

#[test]
fn analyze_empty_ok() {
    setup();
    let obs: Vec<SkillObservation> = vec![];
    let ctx = ObserverBackendContext::default();
    let out = analyze_with_active_backend(&obs, &ctx).unwrap();
    assert!(out.is_empty());
}

#[test]
fn unknown_backend_errors() {
    setup();
    assert!(set_active_observer_backend("nope").is_err());
}
