//! `runtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;

/// 构造审批请求（无来源徽标）。
fn permission_request(call_id: &str) -> ava_harness::tools::PermissionRequest {
    ava_harness::tools::PermissionRequest {
        tool_name: "Shell".to_string(),
        arguments: serde_json::json!({ "command": "echo hi" }),
        reason: "需要执行命令".to_string(),
        tool_call_id: Some(call_id.to_string()),
        source_agent_id: None,
        subject: None,
        suggest: None,
    }
}

/// 在运行时注册会话广播通道并返回订阅端。
fn subscribe_session(runtime: &SessionRuntime, id: &str) -> broadcast::Receiver<SessionEvent> {
    let mut map = runtime
        .broadcast
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.entry(id.to_string())
        .or_insert_with(|| broadcast::channel(8).0)
        .subscribe()
}

#[test]
fn broadcast_tags_a2a_sender_on_permission_required() {
    let runtime = SessionRuntime::new();
    let funnel = runtime.session_broadcast();
    let mut rx = subscribe_session(&runtime, "s1");
    runtime
        .a2a_senders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert("s1".to_string(), "peer-a(i-1)".to_string());

    funnel(
        "s1",
        &SessionEvent::PermissionRequired {
            request: permission_request("c1"),
        },
    );
    // 广播通道拿到标注事件（审批卡「来自实例 X」）。
    match rx.try_recv().unwrap() {
        SessionEvent::PermissionRequired { request } => {
            assert_eq!(request.source_agent_id, Some("peer-a(i-1)".to_string()));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    // 未决审批表同源拿到同一标注事件（REST 恢复一致）。
    let pending = runtime
        .pending_approvals
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get("s1")
        .cloned()
        .unwrap_or_default();
    match &pending[0] {
        SessionEvent::PermissionRequired { request } => {
            assert_eq!(request.source_agent_id, Some("peer-a(i-1)".to_string()));
        }
        other => panic!("unexpected pending event: {other:?}"),
    }
}

#[test]
fn broadcast_keeps_existing_source_badge_and_untagged_sessions() {
    let runtime = SessionRuntime::new();
    let funnel = runtime.session_broadcast();
    let mut rx = subscribe_session(&runtime, "s1");
    runtime
        .a2a_senders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert("s1".to_string(), "peer-a(i-1)".to_string());

    // 子代理桥已带徽标的请求不覆盖。
    let mut tagged = permission_request("c1");
    tagged.source_agent_id = Some("subagent:agent-1".to_string());
    funnel("s1", &SessionEvent::PermissionRequired { request: tagged });
    match rx.try_recv().unwrap() {
        SessionEvent::PermissionRequired { request } => {
            assert_eq!(
                request.source_agent_id,
                Some("subagent:agent-1".to_string())
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // 无 A2A 徽标登记的会话不标注（行为不变）。
    let mut rx_plain = subscribe_session(&runtime, "s2");
    funnel(
        "s2",
        &SessionEvent::PermissionRequired {
            request: permission_request("c2"),
        },
    );
    match rx_plain.try_recv().unwrap() {
        SessionEvent::PermissionRequired { request } => {
            assert_eq!(request.source_agent_id, None);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}
