//! `event` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! wire 快照锁定：`loop_event_wire_snapshots` / `domain_event_wire_snapshots_*`
//! 对全部变体逐一断言序列化 JSON 形状（前端锚点
//! `ava-app/src/types/engine.ts`）；构造一律经 `wire!` 宏（[`super::wire`]）与
//! 枚举形态解耦，事件统一重构只改宏展开、本文件零改动。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::transcript::projection::ProjectionKey;
use serde_json::json;

/// `projection_baseline` / `projection_delta` wire 快照（Phase 3 投影族契约；
/// 前端锚点 `ava-app/src/types/projection.ts`）。
#[test]
fn projection_baseline_and_delta_wire_snapshots() {
    let e = wire!(ProjectionBaseline {
        as_of_seq: 3,
        values: [
            (
                ProjectionKey::ContextUsage,
                json!({"used_tokens": 42063, "max_tokens": 200000, "used_percent": 21}),
            ),
            (
                ProjectionKey::TurnStats,
                json!({"turns_executed": 2, "tokens_used": 53896})
            ),
        ]
        .into_iter()
        .collect(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "projection_baseline",
            "as_of_seq": 3,
            "values": {
                "context_usage": {"used_tokens": 42063, "max_tokens": 200000, "used_percent": 21},
                "turn_stats": {"turns_executed": 2, "tokens_used": 53896},
            },
        })
    );

    let e = wire!(ProjectionDelta {
        key: ProjectionKey::ContextUsage,
        as_of_seq: 4,
        value: json!({"used_tokens": 43000, "max_tokens": 200000, "used_percent": 21}),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "projection_delta",
            "key": "context_usage",
            "as_of_seq": 4,
            "value": {"used_tokens": 43000, "max_tokens": 200000, "used_percent": 21},
        })
    );

    // 无值投影：context_usage 序列化为 null（键仍下发）。
    let e = wire!(ProjectionDelta {
        key: ProjectionKey::TurnStats,
        as_of_seq: 1,
        value: serde_json::Value::Null,
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "projection_delta", "key": "turn_stats", "as_of_seq": 1, "value": null})
    );
}

/// 信封形状：SessionEvent 序列化 = 扁平 `{ "type": ... }`（type 值
/// snake_case）。
#[test]
fn serializes_to_flat_engine_shaped_json() {
    let e = wire!(AssistantDelta { text: "hi".into() });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "assistant_delta", "text": "hi"})
    );

    let e = wire!(PermissionRequired {
        request: ava_harness::tools::PermissionRequest {
            tool_name: "WriteFile".into(),
            arguments: json!({"path": "a"}),
            reason: "write".into(),
            tool_call_id: Some("c1".into()),
            source_agent_id: None,
            subject: None,
            suggest: None,
        },
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["type"], json!("permission_required"));
    assert_eq!(v["request"]["tool_name"], json!("WriteFile"));
    assert_eq!(v["request"]["tool_call_id"], json!("c1"));
}

/// `turn_end` / `run_end` / `tool_end` 字段名与前端契约逐字段一致（锚点
/// `ava-app/src/types/engine.ts` 对应 interface；serde(default) 字段可省略，
/// skip_serializing_if 字段为 None 时不下发）。
#[test]
fn turn_end_run_end_and_tool_end_field_names_match_engine_contract() {
    let e = wire!(TurnEnd {
        turn: 2,
        reason: ava_harness::TurnReason::Completed
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({"type": "turn_end", "turn": 2, "reason": "completed"})
    );

    let e = wire!(RunEnd {
        run_id: "run-1".into(),
        outcome: "completed".into(),
        reason: Some(ava_harness::TurnReason::Completed),
        iterations: 2,
        usage: UsageSnapshot {
            input_tokens: 100,
            output_tokens: 20,
            cached_tokens: 5,
            cache_read_tokens: 5,
            cache_write_tokens: 0,
            cost_usd: 0.1
        },
        context: Some(ContextUsage {
            used_tokens: 120,
            max_tokens: 200000,
            used_percent: 1
        }),
        errors: None,
        uuid: "u-re".into(),
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "run_end",
            "run_id": "run-1",
            "outcome": "completed",
            "reason": "completed",
            "iterations": 2,
            "usage": {"input_tokens": 100, "output_tokens": 20, "cached_tokens": 5, "cache_read_tokens": 5, "cache_write_tokens": 0, "cost_usd": 0.1},
            "context": {"used_tokens": 120, "max_tokens": 200000, "used_percent": 1},
            "uuid": "u-re",
        })
    );

    let e = wire!(RunEnd {
        run_id: "run-2".into(),
        outcome: "model_error".into(),
        reason: Some(ava_harness::TurnReason::Error),
        iterations: 1,
        usage: UsageSnapshot::default(),
        context: None,
        errors: Some(vec!["boom".into()]),
        uuid: String::new(),
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "run_end",
            "run_id": "run-2",
            "outcome": "model_error",
            "reason": "error",
            "iterations": 1,
            "usage": {"input_tokens": 0, "output_tokens": 0, "cached_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0, "cost_usd": 0.0},
            "context": null,
            "errors": ["boom"],
            "uuid": "",
        })
    );

    let e = wire!(ToolEnd {
        turn: 1,
        step: 1,
        call_id: "c1".into(),
        name: "ReadFile".into(),
        is_error: false,
        reason: None,
        result: Some("内容".into()),
        uuid: "u-tf".into(),
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "tool_end",
            "turn": 1,
            "step": 1,
            "call_id": "c1",
            "name": "ReadFile",
            "is_error": false,
            "reason": null,
            "result": "内容",
            "uuid": "u-tf",
        })
    );
}

/// `task_end` 合并契约（2/3 态模型）形状：outcome = completed / failed，
/// `error` 仅 failed 携带（skip_serializing_if = None 不下发）。
#[test]
fn task_end_merges_completed_and_failed_shapes() {
    let e = wire!(TaskEnd {
        task_id: "task-1".into(),
        outcome: "completed".into(),
        error: None
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({"type": "task_end", "task_id": "task-1", "outcome": "completed"})
    );

    let e = wire!(TaskEnd {
        task_id: "task-1".into(),
        outcome: "failed".into(),
        error: Some("boom".into()),
    });
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({"type": "task_end", "task_id": "task-1", "outcome": "failed", "error": "boom"})
    );
}

/// `messages_state` 快照信封形状（S5 收编 ws/mod.rs 裸 json!）：载荷字段为
/// 复数 `messages`（区别于 `message_upserted` 的单数 `message`）；全量形态
/// （`cursor` / `has_more` 为 None）两字段省略不序列化（旧客户端 wire 兼容）；
/// 顺带锁定 `message_upserted` 单数投影形状锚点。
#[test]
fn messages_state_and_message_upserted_envelope_shapes() {
    let dto = crate::sessions::MessageDto {
        id: "m-1".into(),
        role: "user".into(),
        content: "hi".into(),
        timestamp: "2026-10-16T00:00:00Z".into(),
        session_id: "s-1".into(),
        tool_name: None,
        tool_status: None,
        tool_call_id: None,
        tool_args: None,
        model: None,
        thinking: None,
        subagent: None,
        notice: None,
        attachments: Vec::new(),
        images: Vec::new(),
        agent_name: None,
        branch: None,
        sender: None,
        team_turn: None,
        goal_round: None,
    };
    let e = wire!(Message dto.clone());
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "message_upserted",
            "message": {"id": "m-1", "role": "user", "content": "hi", "timestamp": "2026-10-16T00:00:00Z", "session_id": "s-1"},
        })
    );

    let e = wire!(MessagesState vec![dto.clone()]);
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "messages_state",
            "messages": [{"id": "m-1", "role": "user", "content": "hi", "timestamp": "2026-10-16T00:00:00Z", "session_id": "s-1"}],
        })
    );

    // 演进 B 尾窗快照形态：`cursor` + `has_more` 随发（WS 升级带 `window`
    // 参数；对齐 dsh follow 快照）。
    let e = SessionEvent::MessagesState {
        messages: vec![dto],
        cursor: Some("m-1".into()),
        has_more: Some(true),
    };
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "messages_state",
            "messages": [{"id": "m-1", "role": "user", "content": "hi", "timestamp": "2026-10-16T00:00:00Z", "session_id": "s-1"}],
            "cursor": "m-1",
            "has_more": true,
        })
    );
}

/// 主循环事件族逐变体 wire 快照（每变体一个代表性样本，断言完整 JSON 形状；
/// `skip_serializing_if` 字段以 None 取样锁定省略语义，无 skip 的 Option 字段
/// 以 None 取样锁定 `null` 语义）。
#[test]
fn loop_event_wire_snapshots() {
    let e = wire!(TurnStart {
        input: "你好".into(),
        uuid: "u-ts".into(),
        run_id: "r-1".into(),
        source: "user".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "turn_start", "input": "你好", "uuid": "u-ts", "run_id": "r-1", "source": "user"})
    );

    let e = wire!(AssistantDelta { text: "hi".into() });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "assistant_delta", "text": "hi"})
    );

    let e = wire!(ReasoningDelta {
        text: "思考中".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "reasoning_delta", "text": "思考中"})
    );

    let e = wire!(ToolCallStart {
        call_id: "c1".into(),
        name: "WriteFile".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "tool_call_start", "call_id": "c1", "name": "WriteFile"})
    );

    let e = wire!(ToolCallDelta {
        call_id: "c1".into(),
        delta: "{\"pa".into(),
        chars: 4
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "tool_call_delta", "call_id": "c1", "delta": "{\"pa", "chars": 4})
    );

    let e = wire!(AssistantMessage {
        text: "答案".into(),
        tool_calls: vec!["ReadFile".into()],
        uuid: "u-am".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "assistant_message", "text": "答案", "tool_calls": ["ReadFile"], "uuid": "u-am"})
    );

    let e = wire!(ToolStart {
        turn: 1,
        step: 2,
        call_id: "c2".into(),
        name: "ReadFile".into(),
        args: json!({"path": "a"}),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "tool_start", "turn": 1, "step": 2, "call_id": "c2", "name": "ReadFile", "args": {"path": "a"}})
    );

    let e = wire!(ToolProgress {
        call_id: "c2".into(),
        partial: "解析中".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "tool_progress", "call_id": "c2", "partial": "解析中"})
    );

    let e = wire!(ToolEnd {
        turn: 1,
        step: 2,
        call_id: "c2".into(),
        name: "ReadFile".into(),
        is_error: false,
        reason: None,
        result: Some("内容".into()),
        uuid: "u-te".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "tool_end",
            "turn": 1,
            "step": 2,
            "call_id": "c2",
            "name": "ReadFile",
            "is_error": false,
            "reason": null,
            "result": "内容",
            "uuid": "u-te",
        })
    );

    let e = wire!(StepEnd {
        turn: 1,
        step: 1,
        usage: UsageSnapshot {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 2,
            cache_read_tokens: 2,
            cache_write_tokens: 0,
            cost_usd: 0.01
        },
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "step_end",
            "turn": 1,
            "step": 1,
            "usage": {"input_tokens": 10, "output_tokens": 5, "cached_tokens": 2, "cache_read_tokens": 2, "cache_write_tokens": 0, "cost_usd": 0.01},
        })
    );

    let e = wire!(UsageUpdated {
        usage: UsageSnapshot {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 2,
            cache_read_tokens: 2,
            cache_write_tokens: 0,
            cost_usd: 0.01
        },
        context: Some(ContextUsage {
            used_tokens: 120,
            max_tokens: 200000,
            used_percent: 1
        }),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "usage_updated",
            "usage": {"input_tokens": 10, "output_tokens": 5, "cached_tokens": 2, "cache_read_tokens": 2, "cache_write_tokens": 0, "cost_usd": 0.01},
            "context": {"used_tokens": 120, "max_tokens": 200000, "used_percent": 1},
        })
    );

    let e = wire!(TurnEnd {
        turn: 3,
        reason: ava_harness::TurnReason::Completed
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "turn_end", "turn": 3, "reason": "completed"})
    );

    let e = wire!(RunEnd {
        run_id: "r-1".into(),
        outcome: "completed".into(),
        reason: Some(ava_harness::TurnReason::Completed),
        iterations: 3,
        usage: UsageSnapshot {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 2,
            cache_read_tokens: 2,
            cache_write_tokens: 0,
            cost_usd: 0.01
        },
        context: None,
        errors: None,
        uuid: "u-re".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "run_end",
            "run_id": "r-1",
            "outcome": "completed",
            "reason": "completed",
            "iterations": 3,
            "usage": {"input_tokens": 10, "output_tokens": 5, "cached_tokens": 2, "cache_read_tokens": 2, "cache_write_tokens": 0, "cost_usd": 0.01},
            "context": null,
            "uuid": "u-re",
        })
    );
}

/// 领域事件族逐变体 wire 快照 —— 审批/插话/通知/压缩族（`request` 内层
/// `source_agent_id` 与 `usage` / `reason` 以 None 取样锁定 skip 语义）。
#[test]
fn domain_event_wire_snapshots_approval_and_compaction() {
    let e = wire!(PermissionRequired {
        request: ava_harness::tools::PermissionRequest {
            tool_name: "RunCommand".into(),
            arguments: json!({"cmd": "ls"}),
            reason: "执行命令".into(),
            tool_call_id: Some("c3".into()),
            source_agent_id: None,
            subject: None,
            suggest: None,
        },
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "permission_required",
            "request": {"tool_name": "RunCommand", "arguments": {"cmd": "ls"}, "reason": "执行命令", "tool_call_id": "c3"},
        })
    );

    let e = wire!(DirectoryRequested {
        reason: "写入配置".into(),
        path: "C:/tmp/a.txt".into(),
        writable: true
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "directory_requested", "reason": "写入配置", "path": "C:/tmp/a.txt", "writable": true})
    );

    let e = wire!(QuestionRequested {
        message: "选哪个？".into(),
        schema: json!({"type": "string"}),
        tool_call_id: "c4".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "question_requested", "message": "选哪个？", "schema": {"type": "string"}, "tool_call_id": "c4"})
    );

    let e = wire!(PlanProposed {
        plan: "# 计划\n1. 实现".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "plan_proposed", "plan": "# 计划\n1. 实现"})
    );

    let e = wire!(ApprovalResolved {
        kind: "approval".into(),
        key: "c3".into(),
        outcome: "denied".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "approval_resolved", "kind": "approval", "key": "c3", "outcome": "denied"})
    );

    let e = wire!(InputQueued {
        id: "q-1".into(),
        text: "插话".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "input_queued", "id": "q-1", "text": "插话"})
    );

    let e = wire!(InputInjected {
        id: "q-1".into(),
        text: "插话".into(),
        uuid: "u-ii".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "input_injected", "id": "q-1", "text": "插话", "uuid": "u-ii"})
    );

    let e = wire!(InputQueuedCancelled { id: "q-1".into() });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "input_queued_cancelled", "id": "q-1"})
    );

    let e = wire!(InputQueuedUpdated {
        id: "q-1".into(),
        text: "改话".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "input_queued_updated", "id": "q-1", "text": "改话"})
    );

    let e = wire!(Notice {
        kind: "mode_changed".into(),
        text: "n".into(),
        uuid: "u-no".into(),
        usage: None
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "notice", "kind": "mode_changed", "text": "n", "uuid": "u-no"})
    );

    let e = wire!(Notice {
        kind: "compacted".into(),
        text: "c".into(),
        uuid: "u-no2".into(),
        usage: Some(ContextUsage {
            used_tokens: 120,
            max_tokens: 200000,
            used_percent: 1
        }),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "notice",
            "kind": "compacted",
            "text": "c",
            "uuid": "u-no2",
            "usage": {"used_tokens": 120, "max_tokens": 200000, "used_percent": 1},
        })
    );

    let e = wire!(CompactionStart {
        source: "auto".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "compaction_start", "source": "auto"})
    );

    let e = wire!(CompactionSummary {
        text: "摘要".into(),
        messages_summarized: 12,
        pre_tokens: 1000,
        post_tokens: 300,
        uuid: "u-cs".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "compaction_summary",
            "text": "摘要",
            "messages_summarized": 12,
            "pre_tokens": 1000,
            "post_tokens": 300,
            "uuid": "u-cs",
        })
    );

    let e = wire!(CompactionPrune {
        count: 3,
        tokens_saved: 450
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "compaction_prune", "count": 3, "tokens_saved": 450})
    );

    let e = wire!(CompactionEnd {
        outcome: "completed".into(),
        reason: None,
        pre_compact_tokens: 1000,
        post_compact_tokens: 300,
        messages_summarized: 12,
        context: Some(ContextUsage {
            used_tokens: 120,
            max_tokens: 200000,
            used_percent: 1
        }),
        uuid: String::new(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "compaction_end",
            "outcome": "completed",
            "pre_compact_tokens": 1000,
            "post_compact_tokens": 300,
            "messages_summarized": 12,
            "context": {"used_tokens": 120, "max_tokens": 200000, "used_percent": 1},
        })
    );
}

/// 领域事件族逐变体 wire 快照 —— 子代理/任务/live-only 族（`agent_id` /
/// `error` 以 Some 取样锁定字段名，`last_tool_args` / `last_tool_status` /
/// `last_tool_result` / `permission` 以 None 取样锁定 `null` 语义，
/// `description` 以双样本锁定 Some/省略两态）。
#[test]
fn domain_event_wire_snapshots_subagent_and_live_only() {
    let e = wire!(TodoUpdated {
        todos: vec![json!({"content": "写代码", "status": "pending"})]
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "todo_updated", "todos": [{"content": "写代码", "status": "pending"}]})
    );

    let e = wire!(SubagentStarted {
        label: "Worker".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "subagent_started", "label": "Worker"})
    );

    let e = wire!(SubagentDone {
        label: "Worker".into(),
        result: "完成".into(),
        agent_id: Some("ag-1".into())
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "subagent_done", "label": "Worker", "result": "完成", "agent_id": "ag-1"})
    );

    let e = wire!(SubagentDone {
        label: "Worker".into(),
        result: "完成".into(),
        agent_id: None
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "subagent_done", "label": "Worker", "result": "完成"})
    );

    let e = wire!(SubagentProgress {
        label: "Worker".into(),
        agent_id: "ag-1".into(),
        thought: "想".into(),
        thought_thinking: Some("深层".into()),
        last_tool: Some("ReadFile".into()),
        last_tool_args: Some(json!({"path": "a"})),
        last_tool_status: None,
        last_tool_result: None,
        tool_count: 2,
        tokens: 99,
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "subagent_progress",
            "label": "Worker",
            "agent_id": "ag-1",
            "thought": "想",
            "thought_thinking": "深层",
            "last_tool": "ReadFile",
            "last_tool_args": {"path": "a"},
            "last_tool_status": null,
            "last_tool_result": null,
            "tool_count": 2,
            "tokens": 99,
        })
    );

    let e = wire!(TaskCreated {
        task_id: "t-1".into(),
        kind: "background".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "task_created", "task_id": "t-1", "kind": "background"})
    );

    let e = wire!(TaskEnd {
        task_id: "t-1".into(),
        outcome: "completed".into(),
        error: None
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "task_end", "task_id": "t-1", "outcome": "completed"})
    );

    let e = wire!(Tombstone {
        message: "会话已删除".into()
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "tombstone", "message": "会话已删除"})
    );

    let e = wire!(TurnContext {
        entries: vec![ContextEntry {
            kind: "system_section".into(),
            source: "system".into(),
            detail: "系统提示".into(),
            chars: 120,
        }],
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "turn_context",
            "entries": [{"kind": "system_section", "source": "system", "detail": "系统提示", "chars": 120}],
        })
    );

    let e = wire!(ProviderRetrying {
        attempt: 2,
        max_retries: 5,
        delay_ms: 800,
        reason: "rate limited".into(),
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "provider_retrying", "attempt": 2, "max_retries": 5, "delay_ms": 800, "reason": "rate limited"})
    );

    let e = wire!(HookExecuted {
        hook_event: "PreToolUse".into(),
        matcher: Some("Write*".into()),
        hook_count: 2,
        blocked: false,
        permission: None,
        error_count: 0,
        context_count: 1,
        duration_ms: 12,
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "hook_executed",
            "hook_event": "PreToolUse",
            "matcher": "Write*",
            "hook_count": 2,
            "blocked": false,
            "permission": null,
            "error_count": 0,
            "context_count": 1,
            "duration_ms": 12,
        })
    );

    let e = wire!(WorkspaceChanges {
        turn_uuid: "u-wc".into(),
        seq: 7
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({"type": "workspace_changes", "turn_uuid": "u-wc", "seq": 7})
    );

    let e = wire!(DeliverablesPresented {
        turn_uuid: "u-dp".into(),
        files: vec![
            PresentedFileRef {
                path: "C:/ws/report.md".into(),
                display: "report.md".into(),
                description: Some("周报".into()),
            },
            PresentedFileRef {
                path: "C:/ws/data.csv".into(),
                display: "data.csv".into(),
                description: None,
            },
        ],
    });
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        json!({
            "type": "deliverables_presented",
            "turn_uuid": "u-dp",
            "files": [
                {"path": "C:/ws/report.md", "display": "report.md", "description": "周报"},
                {"path": "C:/ws/data.csv", "display": "data.csv"},
            ],
        })
    );
}

/// 缓存分项换算：`cached_tokens` 恒等于读写之和，读写分项可区分（ADR-016 D1）。
#[test]
fn usage_snapshot_splits_cache_read_and_write() {
    let usage = ava_providers::Usage {
        input_tokens: 900,
        output_tokens: 40,
        cache_read: 2400,
        cache_write: 100,
    };
    assert_eq!(
        UsageSnapshot::from(&usage),
        UsageSnapshot {
            input_tokens: 900,
            output_tokens: 40,
            cached_tokens: 2500,
            cache_read_tokens: 2400,
            cache_write_tokens: 100,
            cost_usd: 0.0,
        }
    );

    let mut accumulated = UsageSnapshot::default();
    accumulated += &usage;
    accumulated += &usage;
    assert_eq!(
        accumulated.cached_tokens,
        accumulated.cache_read_tokens + accumulated.cache_write_tokens
    );
    assert_eq!(accumulated.cache_read_tokens, 4800);
    assert_eq!(accumulated.cache_write_tokens, 200);
}
