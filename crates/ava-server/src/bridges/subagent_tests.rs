//! `subagent` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::session_run::SessionEvent;

type Emitted = Arc<std::sync::Mutex<Vec<SessionEvent>>>;

fn collector() -> (SubagentEmitter, Emitted) {
    let emitted: Emitted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&emitted);
    let emit: SubagentEmitter = Arc::new(move |e: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(e.clone());
    });
    (emit, emitted)
}

#[test]
fn orchestration_tool_start_maps_to_started() {
    for name in ["SpawnAgent", "Worker", "DelegateToExpert"] {
        let (emit, emitted) = collector();
        emit_subagent_started(name, &emit);
        let got = emitted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(got.len(), 1, "工具 {name} 应合成 started");
        assert!(matches!(&got[0], SessionEvent::SubagentStarted { label } if label == name));
    }
}

#[test]
fn non_orchestration_tool_name_is_ignored() {
    let (emit, emitted) = collector();
    emit_subagent_started("ReadFile", &emit);
    assert!(emitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty());
}

#[test]
fn subagent_started_serialization_matches_frontend_contract() {
    let event = SessionEvent::SubagentStarted {
        label: "SpawnAgent".into(),
    };
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "subagent_started");
    assert_eq!(json["label"], "SpawnAgent");
}
