//! `im_inbound` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use ava_channel::model::{ChannelKind, ConversationKind, InboundMessage};

use super::build_briefing;

/// 构造一条入站消息（文本正文）。
fn inbound(
    channel: &str,
    sender_name: Option<&str>,
    sender_id: &str,
    content: &str,
) -> InboundMessage {
    let kind = ChannelKind::new(channel);
    let external_id = format!("msg-{sender_id}-{}", content.len());
    InboundMessage::new(
        kind,
        "account-1",
        external_id,
        "conv-1",
        ConversationKind::Direct,
        ava_channel::model::ChannelSender {
            id: sender_id.to_string(),
            display_name: sender_name.map(str::to_string),
            tenant_id: None,
            raw: None,
        },
        content.to_string(),
        serde_json::json!({}),
    )
}

#[test]
fn briefing_lists_messages_with_sender_and_channel() {
    let batch = vec![
        inbound("feishu", Some("张三"), "u1", "帮我看下构建日志"),
        inbound("dingtalk", None, "u2", "明天同步一下进度"),
    ];
    let brief = build_briefing(&batch);
    assert!(brief.starts_with("[IM 来信] 渠道收到 2 条新消息"));
    assert!(brief.contains("[feishu] 张三：帮我看下构建日志"));
    assert!(
        brief.contains("[dingtalk] u2：明天同步一下进度"),
        "无 display_name 回退 sender id"
    );
    assert!(brief.contains("send_message_to_user"));
}

#[test]
fn briefing_truncates_content_and_summarizes_overflow() {
    let batch: Vec<InboundMessage> = (0..7)
        .map(|i| {
            let content = format!("消息{}{}", "很长".repeat(60), i);
            inbound("feishu", None, "u", &content)
        })
        .collect();
    let brief = build_briefing(&batch);
    assert!(brief.contains("7 条新消息"));
    assert!(brief.contains("（另有 2 条略）"));
    // 单条正文截断到 CONTENT_MAX_CHARS（不含尾部序号溢出）。
    let line = brief.lines().nth(1).expect("首条消息行");
    assert!(line.chars().count() < 160, "单条消息应被截断：{line}");
}
