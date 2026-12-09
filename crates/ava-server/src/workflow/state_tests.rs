//! `state` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use ava_workflow::{AgentRunParams, WorkflowProgram};
use serde_json::json;

fn program() -> WorkflowProgram {
    serde_json::from_value(json!({
        "name": "demo",
        "steps": []
    }))
    .unwrap_or_else(|_| unreachable!())
}

fn event_params() -> AgentRunParams {
    AgentRunParams {
        prompt: "p".to_string(),
        agent_type: None,
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: None,
        label: Some("调研".to_string()),
        phase: None,
        isolation: None,
    }
}

#[test]
fn reducer_tracks_phases_agents_and_terminal_status() {
    let mut state = RunState::new("run-1", &program(), "ws");
    let params = event_params();
    let key = ava_workflow::agent_call_key(&params);

    for event in [
        WorkflowEvent::RunStarted {
            run_id: "run-1".to_string(),
            name: "demo".to_string(),
            description: None,
            declared_phases: Vec::new(),
        },
        WorkflowEvent::PhaseStarted {
            run_id: "run-1".to_string(),
            phase: "调研".to_string(),
        },
        WorkflowEvent::AgentStarted {
            run_id: "run-1".to_string(),
            seq: 0,
            label: Some("调研".to_string()),
            phase: Some("调研".to_string()),
        },
        WorkflowEvent::AgentProgress {
            run_id: "run-1".to_string(),
            seq: 0,
            token_count: 120,
            tool_count: 3,
            last_tool: Some("Grep".to_string()),
        },
        WorkflowEvent::AgentDone {
            run_id: "run-1".to_string(),
            seq: 0,
            label: Some("调研".to_string()),
            phase: Some("调研".to_string()),
            result: AgentRunResult::Ok {
                output: json!({"done": true}),
                output_tokens: 10,
                token_count: 120,
                tool_count: 3,
                model: None,
            },
        },
        WorkflowEvent::PhaseDone {
            run_id: "run-1".to_string(),
            phase: "调研".to_string(),
        },
        WorkflowEvent::RunDone {
            run_id: "run-1".to_string(),
            status: RunStatus::Completed,
            return_value: Some(json!({"done": true})),
            error: None,
        },
    ] {
        apply_event(&mut state, &event);
    }

    assert_eq!(state.status, RunStateStatus::Completed);
    assert_eq!(state.phases_done, vec!["调研".to_string()]);
    assert_eq!(state.current_phase, None);
    assert_eq!(state.agents.len(), 1);
    assert_eq!(state.agents[0].status, "ok");
    assert_eq!(state.agents[0].token_count, 120);
    assert_eq!(state.agents[0].last_tool.as_deref(), Some("Grep"));
    assert_eq!(state.return_value, Some(json!({"done": true})));
    // key 稳定性回归：同参数 → 同 key（journal 重放正确性的前提）。
    assert_eq!(ava_workflow::agent_call_key(&params), key);
}

#[test]
fn agent_done_without_started_creates_view_and_dead_carries_detail() {
    let mut state = RunState::new("run-2", &program(), "ws");
    apply_event(
        &mut state,
        &WorkflowEvent::AgentDone {
            run_id: "run-2".to_string(),
            seq: 7,
            label: Some("汇总".to_string()),
            phase: None,
            result: AgentRunResult::Dead {
                reason: ava_workflow::DeadReason::NoStructuredOutput,
                detail: Some("plain text".to_string()),
            },
        },
    );
    assert_eq!(state.agents.len(), 1);
    assert_eq!(state.agents[0].seq, 7);
    assert_eq!(state.agents[0].status, "dead");
    assert_eq!(
        state.agents[0].detail.as_deref(),
        Some("no-structured-output: plain text")
    );
}

#[test]
fn log_ring_is_capped() {
    let mut state = RunState::new("run-3", &program(), "ws");
    for i in 0..(MAX_LOGS + 10) {
        apply_event(
            &mut state,
            &WorkflowEvent::Log {
                run_id: "run-3".to_string(),
                message: format!("log {i}"),
            },
        );
    }
    assert_eq!(state.logs.len(), MAX_LOGS);
    assert_eq!(state.logs[0], format!("log {}", 10));
}
