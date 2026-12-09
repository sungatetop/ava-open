//! `channel_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::any::Any;
use std::future::Future;
use std::pin::Pin;

use ava_channel::model::ChannelCapabilities;
use ava_channel::{ChannelAdapter, ChannelError};

/// 原生执行 helper（无取消、无进度消费），结果取 `details`。
async fn run(tool: &ChannelInfoTool, arguments: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

/// 最小 mock 适配器：固定返回成员/用户/群详情载荷，验证工具分发与绑定默认值。
struct MockAdapter;

impl ChannelAdapter for MockAdapter {
    fn channel(&self) -> ChannelKind {
        ChannelKind::new(ChannelKind::FEISHU)
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::default()
    }

    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }

    fn test_connection(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }

    fn send_text<'a>(
        &'a self,
        _target_id: &'a str,
        _content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async { Ok("mock_msg".to_string()) })
    }

    fn set_event_sender(&self, _tx: tokio::sync::mpsc::UnboundedSender<(ChannelKind, Value)>) {}

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_group_members<'a>(
        &'a self,
        group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            Ok(json!({
                "chat_id": group_id,
                "has_more": false,
                "member_total": 2,
                "items": [
                    { "member_id": "ou_alice", "name": "Alice", "member_id_type": "open_id" },
                    { "member_id": "ou_bob", "name": "Bob", "member_id_type": "open_id" }
                ],
            }))
        })
    }

    fn get_user_info<'a>(
        &'a self,
        user_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            Ok(json!({ "open_id": user_id, "name": "Alice", "job_title": "工程师" }))
        })
    }

    fn get_chat_info<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(
            async move { Ok(json!({ "chat_id": chat_id, "name": "测试群", "user_count": 2 })) },
        )
    }
}

async fn tool_with_binding() -> ChannelInfoTool {
    let manager = Arc::new(ChannelManager::new());
    manager
        .replace(Arc::new(MockAdapter) as Arc<dyn ChannelAdapter>)
        .await;
    ChannelInfoTool::new(
        Arc::clone(&manager),
        Some(ChannelKind::new(ChannelKind::FEISHU)),
        Some("oc_bound".to_string()),
    )
}

#[tokio::test]
async fn members_uses_bound_defaults_without_args() {
    let tool = tool_with_binding().await;
    let out = run(&tool, json!({ "action": "members" }))
        .await
        .expect("members should succeed with bound defaults");
    assert_eq!(out["ok"], true);
    assert_eq!(out["chatId"], "oc_bound");
    assert_eq!(out["data"]["member_total"], 2);
    assert_eq!(out["data"]["items"][0]["member_id"], "ou_alice");
}

#[tokio::test]
async fn member_info_requires_member_id() {
    let tool = tool_with_binding().await;
    let err = run(&tool, json!({ "action": "member_info" }))
        .await
        .expect_err("member_info without member_id should fail");
    assert!(err.contains("member_id"));
    let out = run(
        &tool,
        json!({ "action": "member_info", "member_id": "ou_alice" }),
    )
    .await
    .expect("member_info with member_id should succeed");
    assert_eq!(out["data"]["name"], "Alice");
    assert_eq!(out["data"]["job_title"], "工程师");
}

#[tokio::test]
async fn chat_info_prefers_explicit_chat_id_over_binding() {
    let tool = tool_with_binding().await;
    let out = run(
        &tool,
        json!({ "action": "chat_info", "chat_id": "oc_explicit" }),
    )
    .await
    .expect("chat_info should succeed");
    assert_eq!(out["chatId"], "oc_explicit");
    assert_eq!(out["data"]["name"], "测试群");
}

#[tokio::test]
async fn unknown_action_and_missing_channel_fail() {
    let tool = tool_with_binding().await;
    let err = run(&tool, json!({ "action": "bogus" }))
        .await
        .expect_err("unknown action should fail");
    assert!(err.contains("未知 action"));

    let unbound = ChannelInfoTool::new(Arc::new(ChannelManager::new()), None, None);
    let err = run(&unbound, json!({ "action": "members" }))
        .await
        .expect_err("unbound channel should fail");
    assert!(err.contains("channel"));
}
