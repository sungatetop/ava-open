//! `delivery` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::channel_partition::PartitionConfig;
use crate::session_run::UsageSnapshot;
use ava_channel::adapter::FeishuConfig;
use ava_channel::bus::ChannelEvent;

fn channel_origin() -> MessageOrigin {
    MessageOrigin::Channel {
        channel: ChannelKind::new(ChannelKind::FEISHU),
        target_id: "conv-1".to_string(),
        reply_to_message_id: Some("msg-1".to_string()),
    }
}

/// 测试用 sink：飞书渠道按指定 `reasoning_preview` 配置构造。
fn make_sink(bus: &Arc<ChannelBus>, feishu_preview: ReasoningPreview) -> Arc<ChannelSink> {
    let dir = std::env::temp_dir().join(format!("ava_delivery_sink_{}", std::process::id()));
    let mut partition = PartitionConfig::new(&dir, crate::seat::SeatSlot::new());
    partition.config.feishu = Some(FeishuConfig {
        reasoning_preview: feishu_preview,
        ..FeishuConfig::default()
    });
    ChannelSink::new(Arc::clone(bus), Arc::new(Mutex::new(partition)))
}

#[tokio::test]
async fn channel_sink_maps_session_events_to_outbound_events() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = channel_origin();

    // 1) 中间轮（带工具调用）有文案 → 过程反馈 Message（reply 引用入站消息）。
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::AssistantMessage {
            text: "先查一下".to_string(),
            tool_calls: vec!["read_file".to_string()],
            uuid: String::new(),
        },
    )
    .await;
    // 2) Delta → Delta。
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::AssistantDelta {
            text: "部分回答".to_string(),
        },
    )
    .await;
    // 3) 工具开始 → 过程反馈。
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::ToolStart {
            turn: 1,
            step: 1,
            call_id: String::new(),
            name: "read_file".to_string(),
            args: serde_json::Value::Null,
        },
    )
    .await;
    // 4) 收尾轮（无工具调用）→ 最终 Message。
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::AssistantMessage {
            text: "最终回答".to_string(),
            tool_calls: vec![],
            uuid: String::new(),
        },
    )
    .await;
    // 5) RunEnd → 收尾信号（适配器清理流式状态）。
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::RunEnd {
            run_id: String::new(),
            outcome: "completed".to_string(),
            reason: None,
            iterations: 1,
            usage: UsageSnapshot::default(),
            context: None,
            errors: None,
            uuid: String::new(),
        },
    )
    .await;

    async fn expect_next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ChannelEvent>) {
        match rx.recv().await.expect("event") {
            ChannelEvent::Outbound(evt) => match *evt {
                OutboundEvent::Message {
                    text,
                    reply_to_message_id,
                    ..
                } if text == "先查一下" && reply_to_message_id.as_deref() == Some("msg-1") => {}
                OutboundEvent::Delta {
                    ref text,
                    ref typing_target,
                    ..
                } if text == "部分回答" && typing_target.as_deref() == Some("msg-1") => {}
                OutboundEvent::ToolStarted { ref tool_name, .. } if tool_name == "read_file" => {}
                OutboundEvent::Message { ref text, .. } if text == "最终回答" => {}
                OutboundEvent::TurnEnd { .. } => {}
                other => panic!("unexpected event: {other:?}"),
            },
            other => panic!("unexpected channel event: {other:?}"),
        }
    }
    expect_next(&mut rx).await;
    expect_next(&mut rx).await;
    expect_next(&mut rx).await;
    expect_next(&mut rx).await;
    expect_next(&mut rx).await;
    // 通道内无多余事件。
    assert!(rx.try_recv().is_err());
}

/// 工具生命周期映射：ToolStarted 携带 args 紧凑 JSON 透传（`null`
/// 折叠为 `None`）；ToolFinished 仅转发工具名（完成停留语义）。
#[tokio::test]
async fn channel_sink_forwards_tool_lifecycle_with_args() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = channel_origin();

    sink.deliver(
        "sess-args",
        &origin,
        &SessionEvent::ToolStart {
            turn: 1,
            step: 1,
            call_id: String::new(),
            name: "read_file".to_string(),
            args: serde_json::json!({ "path": "a.rs", "query": "x" }),
        },
    )
    .await;
    sink.deliver(
        "sess-args",
        &origin,
        &SessionEvent::ToolEnd {
            turn: 1,
            step: 1,
            call_id: String::new(),
            name: "read_file".to_string(),
            is_error: false,
            reason: None,
            result: None,
            uuid: String::new(),
        },
    )
    .await;

    match rx.recv().await.expect("event") {
        ChannelEvent::Outbound(evt) => match *evt {
            OutboundEvent::ToolStarted {
                tool_name, args, ..
            } => {
                assert_eq!(tool_name, "read_file");
                assert_eq!(args.as_deref(), Some(r#"{"path":"a.rs","query":"x"}"#));
            }
            other => panic!("unexpected event: {other:?}"),
        },
        other => panic!("unexpected channel event: {other:?}"),
    }
    match rx.recv().await.expect("event") {
        ChannelEvent::Outbound(evt) => match *evt {
            OutboundEvent::ToolFinished { tool_name, .. } => {
                assert_eq!(tool_name, "read_file");
            }
            other => panic!("unexpected event: {other:?}"),
        },
        other => panic!("unexpected channel event: {other:?}"),
    }
    // 通道内无多余事件。
    assert!(rx.try_recv().is_err());
}

/// 空最终轮兜底：收尾轮无文案且无工具调用（两空）→ 补发截断提示
/// Message（reply 语义与正常最终消息一致），通道内无多余事件。
#[tokio::test]
async fn channel_sink_publishes_notice_on_empty_final_turn() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = channel_origin();

    sink.deliver(
        "sess-empty",
        &origin,
        &SessionEvent::AssistantMessage {
            text: String::new(),
            tool_calls: vec![],
            uuid: String::new(),
        },
    )
    .await;

    match rx.recv().await.expect("event") {
        ChannelEvent::Outbound(evt) => match *evt {
            OutboundEvent::Message {
                text,
                reply_to_message_id,
                ..
            } => {
                assert_eq!(text, EMPTY_TURN_NOTICE);
                assert_eq!(reply_to_message_id.as_deref(), Some("msg-1"));
            }
            other => panic!("unexpected event: {other:?}"),
        },
        other => panic!("unexpected channel event: {other:?}"),
    }
    // 通道内无多余事件。
    assert!(rx.try_recv().is_err());
}

/// 负例：带工具调用的空文案轮是中间态（工具随后执行），不补发提示。
#[tokio::test]
async fn channel_sink_skips_notice_for_tool_round_with_empty_text() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = channel_origin();

    sink.deliver(
        "sess-tool",
        &origin,
        &SessionEvent::AssistantMessage {
            text: String::new(),
            tool_calls: vec!["read_file".to_string()],
            uuid: String::new(),
        },
    )
    .await;

    assert!(rx.try_recv().is_err());
}

#[test]
fn compact_tool_args_truncates_on_char_boundary() {
    // 无参数（null）折叠为 None。
    assert_eq!(compact_tool_args(&serde_json::Value::Null), None);
    // 超限截断：≤300 字节且不劈开 UTF-8 字符。
    let big = serde_json::json!({ "k": "汉".repeat(300) });
    let out = compact_tool_args(&big).expect("args");
    assert!(out.len() <= 300);
    assert!(out.is_char_boundary(out.len()));
}

#[tokio::test]
async fn channel_sink_publishes_wechat_origin_target() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = MessageOrigin::Channel {
        channel: ChannelKind::new(ChannelKind::WECHAT),
        target_id: "conv-2".to_string(),
        reply_to_message_id: None,
    };
    assert!(sink.accepts(&origin));
    sink.deliver(
        "sess-2",
        &origin,
        &SessionEvent::AssistantDelta {
            text: "x".to_string(),
        },
    )
    .await;
    let evt = rx.recv().await.expect("event");
    match evt {
        ChannelEvent::Outbound(evt) => {
            assert!(
                matches!(*evt, OutboundEvent::Delta { target_id, .. } if target_id == "conv-2")
            );
        }
        other => panic!("unexpected channel event: {other:?}"),
    }
}

#[tokio::test]
async fn channel_sink_maps_reasoning_delta_to_outbound_reasoning() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Stream);
    let origin = channel_origin();
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::ReasoningDelta {
            text: "思考中".to_string(),
        },
    )
    .await;
    let evt = rx.recv().await.expect("event");
    match evt {
        ChannelEvent::Outbound(evt) => match *evt {
            OutboundEvent::Reasoning {
                target_id, text, ..
            } => {
                assert_eq!(target_id, "conv-1");
                assert_eq!(text, "思考中");
            }
            other => panic!("unexpected event: {other:?}"),
        },
        other => panic!("unexpected channel event: {other:?}"),
    }
    // 单一事件，无多余发布。
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn channel_sink_drops_reasoning_delta_when_preview_off() {
    let bus = Arc::new(ChannelBus::new());
    let mut rx = bus.take_receiver().expect("receiver");
    let sink = make_sink(&bus, ReasoningPreview::Off);
    let origin = channel_origin();
    sink.deliver(
        "sess-1",
        &origin,
        &SessionEvent::ReasoningDelta {
            text: "思考中".to_string(),
        },
    )
    .await;
    // off：sink 侧直接丢弃，不进 bus。
    assert!(rx.try_recv().is_err());
}
