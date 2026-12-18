//! `ws_approver` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use ava_harness::tools::{ApprovalOutcome, Approver, PermissionRequest};

use super::WsApprover;

fn request(tool_name: &str, arguments: Value) -> PermissionRequest {
    PermissionRequest {
        tool_name: tool_name.into(),
        arguments,
        reason: "test".into(),
        tool_call_id: Some("call-1".into()),
        source_agent_id: None,
        subject: None,
        suggest: None,
    }
}

#[tokio::test]
async fn reply_match_carries_app_id() {
    let approver = WsApprover::new();
    let req = request(
        "UiAction",
        json!({ "action": "click", "ref": 3, "app_id": "notepad" }),
    );
    let pending = {
        let clone = approver.clone();
        tokio::spawn(async move { clone.approve(&req).await })
    };
    // 等登记项入表（无超时审批设计：approve 会一直挂起等待回填）。
    for _ in 0..50 {
        if approver.peek("call-1").await.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let matched = approver
        .reply("call-1", ApprovalOutcome::Once)
        .await
        .expect("pending entry");
    assert_eq!(matched.app_id.as_deref(), Some("notepad"));
    assert_eq!(matched.tool_name, "UiAction");
    assert_eq!(pending.await.expect("join"), ApprovalOutcome::Once);
}

#[tokio::test]
async fn unresolvable_app_id_does_not_consult_app_consent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let approver = WsApprover::new().with_app_consent(Arc::new(move |_key: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        ava_computer::AppConsent::Allow
    }));
    // 不存在的 app_id：身份解析失败 → 不查授权，仍需审批。
    let req = request(
        "UiAction",
        json!({ "action": "click", "ref": 3, "app_id": "no-such-app-42" }),
    );
    assert!(!approver.pre_approved(&req).await);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn window_title_only_request_does_not_consult_app_consent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let approver = WsApprover::new().with_app_consent(Arc::new(move |_key: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        ava_computer::AppConsent::Allow
    }));
    let req = request(
        "UiSnapshot",
        json!({ "window_title": "Untitled - Notepad" }),
    );
    assert!(!approver.pre_approved(&req).await);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tool_grant_still_short_circuits_without_app_id() {
    let approver = WsApprover::new();
    let mut grants = approver.grants().await;
    grants.allow_tool("UiAction");
    approver.set_grants(grants).await;
    assert!(
        approver
            .pre_approved(&request("UiAction", json!({ "ref": 1 })))
            .await
    );
}
