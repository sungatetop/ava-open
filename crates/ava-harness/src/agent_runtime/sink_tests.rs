//! `sink` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use ava_providers::{ContentBlock, Usage};

use crate::agents::SubAgentProgress;
use crate::event::AgentEvent;
use crate::message::{AgentMessage, AssistantMessage, StopReason};

use super::{emit_progress, sink_chain, snapshot, ProgressHook, ProgressState};

fn assistant(model: &str, text: &str, usage: Usage, stop: StopReason) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::Text { text: text.into() }],
        stop_reason: stop,
        usage,
        ..AssistantMessage::empty(model)
    })
}

#[test]
fn absorb_keeps_last_nonempty_assistant_text() {
    // thinking 模型最终轮 text 常为空白：output 应保留最后一条有效汇报，
    // 全程累积仅进 narrative（progress thought 快照），不污染 output。
    let mut state = ProgressState::default();
    let msg = |text: &str| assistant("model-a", text, Usage::default(), StopReason::EndTurn);
    state.absorb(&AgentEvent::MessageEnd { message: msg("中间过程叙述") });
    state.absorb(&AgentEvent::MessageEnd { message: msg("\n\n") });
    assert_eq!(state.text, "中间过程叙述", "output 取最后一条非空正文");
    assert_eq!(state.narrative, "中间过程叙述\n\n", "narrative 保持全程累积");
}

#[test]
fn absorb_skips_usage_on_error_and_aborted() {
    // Error/Aborted 落定不携带实测 usage，不计入累计。
    let mut state = ProgressState::default();
    state.absorb(&AgentEvent::MessageEnd {
        message: assistant("m", "ok", Usage { input_tokens: 10, output_tokens: 5, ..Usage::default() }, StopReason::EndTurn),
    });
    state.absorb(&AgentEvent::MessageEnd {
        message: assistant("m", "err", Usage { input_tokens: 99, output_tokens: 99, ..Usage::default() }, StopReason::Error),
    });
    state.absorb(&AgentEvent::MessageEnd {
        message: assistant("m", "abort", Usage { input_tokens: 99, output_tokens: 99, ..Usage::default() }, StopReason::Aborted),
    });
    assert_eq!((state.input_tokens, state.output_tokens), (10, 5));
}

#[test]
fn sink_chain_feeds_extra_sinks_and_state() {
    // 额外汇（落盘桥）收到全部事件；聚合状态同步累积。
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let extra_seen = Arc::clone(&seen);
    let extra: crate::event::EventSink = Arc::new(move |event: AgentEvent| {
        if let AgentEvent::MessageEnd { message: AgentMessage::Assistant(a) } = &event {
            for block in &a.content {
                if let ContentBlock::Text { text } = block {
                    extra_seen.lock().unwrap().push(text.clone());
                }
            }
        }
    });
    let state = Arc::new(Mutex::new(ProgressState::default()));
    let sink = sink_chain(vec![extra], Arc::clone(&state), None);
    sink(AgentEvent::MessageEnd {
        message: assistant("m", "hello", Usage::default(), StopReason::EndTurn),
    });
    assert_eq!(*seen.lock().unwrap(), vec!["hello".to_string()]);
    assert_eq!(snapshot(&state).output, "hello");
}

#[test]
fn emit_progress_carries_identity_and_force_beats_throttle() {
    let state = Mutex::new(ProgressState {
        text: "final".into(),
        narrative: "all".into(),
        tool_count: 3,
        input_tokens: 7,
        output_tokens: 3,
        ..ProgressState::default()
    });
    let seen: Arc<Mutex<Vec<SubAgentProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen);
    let hook = ProgressHook {
        agent_id: "agent-1".into(),
        agent_type: "explore".into(),
        callback: Arc::new(move |p: SubAgentProgress| seen_cb.lock().unwrap().push(p)),
    };
    // 非强制首次发射。
    emit_progress(&state, Some(&hook), None, false);
    // 节流窗口内的非强制发射被跳过。
    emit_progress(&state, Some(&hook), None, false);
    // 强制（run 收口）必达。
    emit_progress(&state, Some(&hook), None, true);
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].agent_id, "agent-1");
    assert_eq!(got[0].agent_type, "explore");
    assert_eq!(got[0].thought, "all");
    assert_eq!(got[0].tool_count, 3);
    assert_eq!(got[0].tokens, 10);
}
