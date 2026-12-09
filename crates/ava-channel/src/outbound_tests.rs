//! `outbound` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::mpsc;

use crate::adapter::{ChannelAdapter, ChannelCapabilities, ChannelError};

/// 内存假适配器：记录发送钩子调用与文本。
#[derive(Debug)]
struct FakeAdapter {
    channel: ChannelKind,
    caps: ChannelCapabilities,
    sent: StdMutex<Vec<String>>,
    typing_calls: AtomicUsize,
    delta_calls: AtomicUsize,
    /// add_typing_reaction 收到的消息 id（按调用顺序）。
    reaction_adds: StdMutex<Vec<String>>,
    reaction_remove_calls: AtomicUsize,
    /// send_reasoning_delta 收到的思考文本（按调用顺序）。
    reasoning_deltas: StdMutex<Vec<String>>,
    /// send_tool_status 收到的 (tool_name, args)（按调用顺序）。
    tool_status_calls: StdMutex<Vec<(String, Option<String>)>>,
    /// send_tool_status 是否上报「已消费」（模拟有流式卡片的平台）。
    tool_status_handled: bool,
}

impl FakeAdapter {
    fn new(caps: ChannelCapabilities) -> Self {
        Self {
            channel: ChannelKind::new("fake"),
            caps,
            sent: StdMutex::new(Vec::new()),
            typing_calls: AtomicUsize::new(0),
            delta_calls: AtomicUsize::new(0),
            reaction_adds: StdMutex::new(Vec::new()),
            reaction_remove_calls: AtomicUsize::new(0),
            reasoning_deltas: StdMutex::new(Vec::new()),
            tool_status_calls: StdMutex::new(Vec::new()),
            tool_status_handled: false,
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn reaction_adds(&self) -> Vec<String> {
        self.reaction_adds.lock().unwrap().clone()
    }

    fn reasoning_deltas(&self) -> Vec<String> {
        self.reasoning_deltas.lock().unwrap().clone()
    }

    fn tool_status_calls(&self) -> Vec<(String, Option<String>)> {
        self.tool_status_calls.lock().unwrap().clone()
    }
}

impl ChannelAdapter for FakeAdapter {
    fn channel(&self) -> ChannelKind {
        self.channel.clone()
    }

    fn capabilities(&self) -> ChannelCapabilities {
        self.caps.clone()
    }

    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move { Ok(()) })
    }

    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move { Ok(()) })
    }

    fn test_connection(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move { Ok(()) })
    }

    fn send_text<'a>(
        &'a self,
        _target_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(content.to_string());
            Ok("msg_id".to_string())
        })
    }

    fn set_event_sender(
        &self,
        _tx: mpsc::UnboundedSender<(ChannelKind, serde_json::Value)>,
    ) {
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn send_typing<'a>(
        &'a self,
        _target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.typing_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn send_delta<'a>(
        &'a self,
        _target_id: &'a str,
        _text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.delta_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn add_typing_reaction<'a>(
        &'a self,
        _target_id: &'a str,
        message_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.reaction_adds
                .lock()
                .unwrap()
                .push(message_id.to_string());
            Ok(())
        })
    }

    fn remove_typing_reaction<'a>(
        &'a self,
        _target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.reaction_remove_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn send_reasoning_delta<'a>(
        &'a self,
        _target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.reasoning_deltas
                .lock()
                .unwrap()
                .push(text.to_string());
            Ok(())
        })
    }

    fn send_tool_status<'a>(
        &'a self,
        _target_id: &'a str,
        tool_name: &'a str,
        args: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.tool_status_calls
                .lock()
                .unwrap()
                .push((tool_name.to_string(), args.map(str::to_string)));
            self.tool_status_handled
        })
    }
}

fn register(adapter: Arc<dyn ChannelAdapter>) -> ChannelManager {
    let manager = ChannelManager::new();
    manager.register(adapter);
    manager
}

#[test]
fn split_respects_chunk_size_and_boundaries() {
    let text = "你好，世界\n".repeat(20) + "这是一个很长的中文段落用来测试硬切分逻辑是否保持字符边界";
    let chunks = split_text_chunks(&text, 16);
    assert!(chunks.len() > 1);
    for chunk in &chunks {
        assert!(chunk.len() <= 32, "chunk too long: {chunk:?}");
        assert!(text.contains(chunk.as_str()));
    }
    assert_eq!(chunks.concat(), text);
}

#[test]
fn short_text_is_single_chunk() {
    assert_eq!(split_text_chunks("short", 100), vec!["short".to_string()]);
}

#[tokio::test]
async fn delta_invokes_typing_and_delta_hooks() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Delta {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            text: "hi".into(),
            typing_target: None,
        },
    )
    .await;
    assert_eq!(adapter.typing_calls.load(Ordering::SeqCst), 1);
    assert_eq!(adapter.delta_calls.load(Ordering::SeqCst), 1);
    assert!(adapter.reaction_adds().is_empty());
    assert!(adapter.sent().is_empty());
}

#[tokio::test]
async fn delta_with_typing_target_adds_reaction() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Delta {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            text: "hi".into(),
            typing_target: Some("om_1".into()),
        },
    )
    .await;
    // add 被调且携带入站消息 id；无 typing_target 时不调（见上一用例）。
    assert_eq!(adapter.reaction_adds(), vec!["om_1".to_string()]);
    assert_eq!(adapter.delta_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn turn_end_removes_typing_reaction() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::TurnEnd {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
        },
    )
    .await;
    assert_eq!(adapter.reaction_remove_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reasoning_forwards_to_send_reasoning_delta() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Reasoning {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            text: "思考中".into(),
        },
    )
    .await;
    assert_eq!(adapter.reasoning_deltas(), vec!["思考中".to_string()]);
    // display-only：不触碰正文与 typing 钩子。
    assert_eq!(adapter.delta_calls.load(Ordering::SeqCst), 0);
    assert_eq!(adapter.typing_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn message_sends_chunked_text() {
    let caps = ChannelCapabilities {
        max_text_length: Some(6),
        ..Default::default()
    };
    let adapter = Arc::new(FakeAdapter::new(caps));
    let manager = register(adapter.clone());
    let text = "aaabbbccc";
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Message {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            text: text.into(),
            reply_to_message_id: None,
            attachments: vec![],
        },
    )
    .await;
    let sent = adapter.sent();
    assert!(sent.len() >= 2, "expected chunked send, got {sent:?}");
    assert_eq!(sent.concat(), text);
}

#[tokio::test]
async fn empty_message_sends_nothing() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Message {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            text: String::new(),
            reply_to_message_id: None,
            attachments: vec![],
        },
    )
    .await;
    assert!(adapter.sent().is_empty());
}

#[tokio::test]
async fn tool_started_without_card_sends_tip() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::ToolStarted {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            tool_name: "search".into(),
            args: None,
        },
    )
    .await;
    // 无卡片（默认未消费）：回退独立文本（存量行为）。
    let sent = adapter.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("search"));
}

#[tokio::test]
async fn tool_started_with_card_consumes_status_line() {
    let mut fake = FakeAdapter::new(ChannelCapabilities::default());
    fake.tool_status_handled = true;
    let adapter = Arc::new(fake);
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::ToolStarted {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            tool_name: "search".into(),
            args: Some(r#"{"query":"x"}"#.into()),
        },
    )
    .await;
    // 已消费：状态行携带工具名与 args 摘要，不发独立文本。
    assert_eq!(
        adapter.tool_status_calls(),
        vec![("search".to_string(), Some(r#"{"query":"x"}"#.to_string()))]
    );
    assert!(adapter.sent().is_empty());
}

#[tokio::test]
async fn tool_finished_forwards_to_status_hook() {
    let mut fake = FakeAdapter::new(ChannelCapabilities::default());
    fake.tool_status_handled = true;
    let adapter = Arc::new(fake);
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::ToolFinished {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            tool_name: "search".into(),
        },
    )
    .await;
    // 完成停留：无 args（完成态行由渠道侧组装），不发独立文本。
    assert_eq!(
        adapter.tool_status_calls(),
        vec![("search".to_string(), None)]
    );
    assert!(adapter.sent().is_empty());
}

#[tokio::test]
async fn tool_finished_without_card_sends_nothing() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::ToolFinished {
            channel: ChannelKind::new("fake"),
            target_id: "u1".into(),
            tool_name: "search".into(),
        },
    )
    .await;
    // 无卡片渠道：钩子被调用（no-op 语义）且不发任何文本。
    assert_eq!(
        adapter.tool_status_calls(),
        vec![("search".to_string(), None)]
    );
    assert!(adapter.sent().is_empty());
}

#[tokio::test]
async fn send_wraps_to_message() {
    let adapter = Arc::new(FakeAdapter::new(ChannelCapabilities::default()));
    let manager = register(adapter.clone());
    let out = OutboundMessage::text(ChannelKind::new("fake"), "default", "u1", "hello");
    OutboundDispatcher::dispatch(&manager, OutboundEvent::Send(Box::new(out))).await;
    assert_eq!(adapter.sent(), vec!["hello".to_string()]);
}

#[tokio::test]
async fn unknown_channel_is_skipped() {
    let manager = ChannelManager::new();
    OutboundDispatcher::dispatch(
        &manager,
        OutboundEvent::Delta {
            channel: ChannelKind::new("nope"),
            target_id: "u1".into(),
            text: "hi".into(),
            typing_target: None,
        },
    )
    .await;
}
