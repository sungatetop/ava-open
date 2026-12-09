//! `runtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn attachment_kind_parses_from_kind_str() {
    assert_eq!(attachment_kind_from_str("image"), Some(AttachmentKind::Image));
    assert_eq!(attachment_kind_from_str("voice"), Some(AttachmentKind::Voice));
    assert_eq!(attachment_kind_from_str("audio"), Some(AttachmentKind::Voice));
    assert_eq!(attachment_kind_from_str("video"), Some(AttachmentKind::Video));
    assert_eq!(attachment_kind_from_str("file"), Some(AttachmentKind::File));
    assert_eq!(attachment_kind_from_str("other"), None);
}

#[test]
fn attachment_kind_infers_from_mime() {
    assert_eq!(
        attachment_kind_from_mime("image/png"),
        Some(AttachmentKind::Image)
    );
    assert_eq!(
        attachment_kind_from_mime("audio/opus"),
        Some(AttachmentKind::Voice)
    );
    assert_eq!(
        attachment_kind_from_mime("video/mp4"),
        Some(AttachmentKind::Video)
    );
    assert_eq!(attachment_kind_from_mime("application/pdf"), None);
}

#[test]
fn dedup_cache_marks_and_prunes() {
    let cache = DedupCache::new(Duration::from_millis(50));
    assert!(cache.check_and_mark("a"));
    assert!(!cache.check_and_mark("a"));
    assert!(cache.check_and_mark("b"));
    std::thread::sleep(Duration::from_millis(60));
    assert!(cache.check_and_mark("a"), "TTL 过期后应重新可处理");
    cache.prune();
}

#[tokio::test]
async fn conversation_locks_serialize_same_key() {
    let locks = ConversationLocks::new();
    let key = ConversationKey::new(ChannelKind::new(ChannelKind::FEISHU), "default", "oc_1", None);
    // 同 key 第二次 lock 会等待；这里只验证能拿到锁（未死锁）。
    let guard = locks.lock(&key).await;
    drop(guard);
    let _guard = locks.lock(&key).await;
}

fn expected_message(msg: &InboundMessage, id: &str) -> InboundMessage {
    let mut expected = InboundMessage::new(
        msg.channel.clone(),
        msg.account_id.clone(),
        id,
        msg.external_conversation_id.clone(),
        msg.conversation_kind,
        msg.sender.clone(),
        msg.content.clone(),
        msg.raw.clone(),
    );
    expected.id = msg.id.clone();
    expected.message_kind = msg.message_kind;
    expected.root_id = msg.root_id.clone();
    expected.received_at = msg.received_at;
    expected
}

#[test]
fn normalize_wechat() {
    let payload = json!({
        "platform": "wechat",
        "from_user_id": "wxid_user1",
        "content": "hello wechat",
        "context_token": "tok",
        "message_id": "msg_1",
        "item_list": [ { "type": 1, "text_item": { "text": "hello wechat" } } ],
    });
    let msg = normalize_wechat_payload(&payload).unwrap();
    let expected = expected_message(&msg, "msg_1");
    assert_eq!(msg, expected);
    assert_eq!(msg.channel, ChannelKind::new(ChannelKind::WECHAT));
    assert_eq!(msg.external_conversation_id, "wxid_user1");
    assert_eq!(msg.sender.id, "wxid_user1");
    assert_eq!(msg.conversation_kind, ConversationKind::Direct);
}

#[test]
fn normalize_dingtalk_group() {
    let payload = json!({
        "specVersion": "1.0",
        "type": "CALLBACK",
        "headers": { "messageId": "dd_msg_1", "topic": "/v1.0/im/bot/messages/get" },
        "data": json!({
            "msgId": "dd_msg_1",
            "conversationId": "cid_abc",
            "conversationType": "2",
            "msgtype": "text",
            "text": { "content": "hello ding" },
            "senderStaffId": "staff_1",
            "senderNick": "Alice",
            "senderCorpId": "corp_1"
        }).to_string(),
    });
    let msg = normalize_dingtalk_payload(&payload).unwrap();
    assert_eq!(msg.channel, ChannelKind::new(ChannelKind::DINGTALK));
    assert_eq!(msg.external_message_id, "dd_msg_1");
    assert_eq!(msg.external_conversation_id, "cid_abc");
    assert_eq!(msg.conversation_kind, ConversationKind::Group);
    assert_eq!(msg.content, "hello ding");
    assert_eq!(msg.sender.id, "staff_1");
    assert_eq!(msg.sender.display_name.as_deref(), Some("Alice"));
}

#[test]
fn normalize_dingtalk_picture_with_attachment() {
    let mut data = json!({
        "msgId": "dd_img_1",
        "conversationId": "cid_abc",
        "conversationType": "1",
        "msgtype": "picture",
        "content": { "downloadCode": "code_x" },
        "senderStaffId": "staff_1"
    });
    // 适配器注入约定：媒体下载后写入 `ava_attachments`（data JSON 内）。
    data["ava_attachments"] = json!([{
        "kind": "image",
        "path": "C:\\temp\\ava_channel_media\\dt_dd_img_1_code.png",
        "mime": "image/png"
    }]);
    let payload = json!({ "data": data.to_string() });
    let msg = normalize_dingtalk_payload(&payload).unwrap();
    assert_eq!(msg.message_kind, MessageKind::Image);
    assert_eq!(msg.attachments.len(), 1);
    assert_eq!(msg.attachments[0].kind, AttachmentKind::Image);
    assert_eq!(msg.attachments[0].mime_type.as_deref(), Some("image/png"));
    assert_eq!(
        msg.attachments[0].local_path.as_deref(),
        Some("C:\\temp\\ava_channel_media\\dt_dd_img_1_code.png")
    );
}

#[test]
fn normalize_dingtalk_file_with_attachment_name() {
    let mut data = json!({
        "msgId": "dd_file_1",
        "conversationId": "cid_abc",
        "conversationType": "1",
        "msgtype": "file",
        "content": { "downloadCode": "code_f", "fileName": "年度报告.pdf" },
        "senderStaffId": "staff_1"
    });
    data["ava_attachments"] = json!([{
        "kind": "file",
        "path": "C:\\temp\\ava_channel_media\\dt_dd_file_1_code.pdf",
        "mime": "application/pdf",
        "name": "年度报告.pdf"
    }]);
    let payload = json!({ "data": data.to_string() });
    let msg = normalize_dingtalk_payload(&payload).unwrap();
    assert_eq!(msg.content, "");
    assert_eq!(msg.attachments.len(), 1);
    assert_eq!(msg.attachments[0].kind, AttachmentKind::File);
    assert_eq!(msg.attachments[0].name.as_deref(), Some("年度报告.pdf"));
}

/// 构造钉钉卡片回调 Stream 帧（data 为 JSON 字符串）。
fn card_callback_frame(data: Value) -> Value {
    json!({
        "specVersion": "1.0",
        "type": "CALLBACK",
        "headers": {
            "messageId": "dd_cb_1",
            "topic": "/v1.0/card/instances/callback"
        },
        "data": data.to_string(),
    })
}

#[test]
fn normalize_dingtalk_card_callback_maps_button_value() {
    // 群聊回调：会话上下文齐全，按钮 value 经优先键 text 取命令文本。
    let data = json!({
        "type": "actionCallback",
        "outTrackId": "track_1",
        "cardBizId": "biz_1",
        "conversationId": "cid_abc",
        "conversationType": "2",
        "senderStaffId": "staff_1",
        "senderNick": "Alice",
        "senderCorpId": "corp_1",
        "content": json!({
            "cardPrivateData": {
                "actionIds": ["1"],
                "params": { "text": "/approve s1 allow" }
            }
        }).to_string(),
    });
    let msg = normalize_dingtalk_payload(&card_callback_frame(data)).unwrap();
    assert_eq!(msg.channel, ChannelKind::new(ChannelKind::DINGTALK));
    assert_eq!(msg.external_message_id, "dd_cb_1");
    assert_eq!(msg.external_conversation_id, "cid_abc");
    assert_eq!(msg.conversation_kind, ConversationKind::Group);
    assert_eq!(msg.content, "/approve s1 allow");
    assert_eq!(msg.sender.id, "staff_1");
    assert_eq!(msg.sender.display_name.as_deref(), Some("Alice"));
    assert_eq!(msg.sender.tenant_id.as_deref(), Some("corp_1"));
    assert!(msg.wants_stream);
}

#[test]
fn normalize_dingtalk_card_callback_falls_back_to_open_space_id() {
    // 单聊回调：无会话上下文，回退建卡 openSpaceId 后缀解析会话与
    // 类别；发送者取官方 userId 字段。
    let data = json!({
        "type": "actionCallback",
        "outTrackId": "track_1",
        "userId": "u_77",
        "corpId": "corp_1",
        "openSpaceId": "dtv1.card//IM_ROBOT.staff9",
        "content": json!({
            "cardPrivateData": {
                "actionIds": ["1"],
                "params": { "action": "/new" }
            }
        }).to_string(),
    });
    let msg = normalize_dingtalk_payload(&card_callback_frame(data)).unwrap();
    assert_eq!(msg.external_message_id, "dd_cb_1");
    assert_eq!(msg.external_conversation_id, "staff9");
    assert_eq!(msg.conversation_kind, ConversationKind::Direct);
    assert_eq!(msg.content, "/new");
    assert_eq!(msg.sender.id, "u_77");
    assert_eq!(msg.sender.tenant_id.as_deref(), Some("corp_1"));
}

#[test]
fn normalize_dingtalk_card_callback_falls_back_to_params_json() {
    // params 无优先键命中：回落整个参数对象紧凑 JSON（键序确定）。
    let data = json!({
        "type": "actionCallback",
        "outTrackId": "track_1",
        "conversationId": "cid_abc",
        "content": json!({
            "cardPrivateData": {
                "params": { "approve": "yes", "session": "s1" }
            }
        }).to_string(),
    });
    let msg = normalize_dingtalk_payload(&card_callback_frame(data)).unwrap();
    assert_eq!(msg.content, r#"{"approve":"yes","session":"s1"}"#);
}

#[test]
fn normalize_dingtalk_card_callback_unrecognized_skips() {
    // 非 actionCallback 类型（无法识别）→ 记 warn 后忽略。
    let data = json!({ "type": "cardForwarded", "outTrackId": "track_1" });
    assert!(normalize_dingtalk_payload(&card_callback_frame(data)).is_err());
    // data 缺失（无法识别）→ 忽略。
    let no_data = json!({
        "specVersion": "1.0",
        "type": "CALLBACK",
        "headers": { "messageId": "dd_cb_2", "topic": "/v1.0/card/instances/callback" }
    });
    assert!(normalize_dingtalk_payload(&no_data).is_err());
}

#[test]
fn normalize_dingtalk_card_callback_empty_value_skips() {
    // 按钮 value 为空（params 空对象）：不入站、仅 ACK。
    let data = json!({
        "type": "actionCallback",
        "outTrackId": "track_1",
        "conversationId": "cid_abc",
        "content": json!({
            "cardPrivateData": { "actionIds": ["1"], "params": {} }
        }).to_string(),
    });
    assert!(normalize_dingtalk_payload(&card_callback_frame(data)).is_err());
}

#[test]
fn normalize_wechat_payload_attaches_media() {
    let payload = json!({
        "platform": "wechat",
        "from_user_id": "u_1",
        "content": "[image]\n[file: 报表.pdf]",
        "context_token": "ct_1",
        "message_id": "wx_msg_1",
        "ava_attachments": [
            {
                "kind": "image",
                "path": "C:\\temp\\ava_channel_media\\wx_abc.png",
                "mime": "image/png"
            },
            {
                "kind": "file",
                "path": "C:\\temp\\ava_channel_media\\wx_def.pdf",
                "mime": "application/pdf",
                "name": "报表.pdf"
            }
        ]
    });
    let msg = normalize_wechat_payload(&payload).unwrap();
    assert_eq!(msg.attachments.len(), 2);
    assert_eq!(msg.attachments[0].kind, AttachmentKind::Image);
    assert_eq!(msg.attachments[0].mime_type.as_deref(), Some("image/png"));
    assert_eq!(msg.attachments[1].kind, AttachmentKind::File);
    assert_eq!(msg.attachments[1].name.as_deref(), Some("报表.pdf"));
}

#[test]
fn normalize_wechat_payload_without_attachments_has_none() {
    let payload = json!({
        "platform": "wechat",
        "from_user_id": "u_1",
        "content": "hello",
        "message_id": "wx_msg_2"
    });
    let msg = normalize_wechat_payload(&payload).unwrap();
    assert!(msg.attachments.is_empty());
}

#[test]
fn dingtalk_audio_recognition_enters_content() {
    let payload = json!({
        "data": json!({
            "msgId": "dd_aud_1",
            "conversationId": "cid_abc",
            "conversationType": "1",
            "msgtype": "audio",
            "content": { "downloadCode": "code_a", "recognition": "帮我查下天气", "duration": 2000 },
            "senderStaffId": "staff_1"
        })
        .to_string()
    });
    let msg = normalize_dingtalk_payload(&payload).unwrap();
    assert_eq!(msg.content, "帮我查下天气");
    assert_eq!(msg.message_kind, MessageKind::Voice);
    assert!(msg.attachments.is_empty(), "语音走转写文本，不进附件");
}

#[test]
fn dingtalk_audio_without_recognition_keeps_placeholder() {
    let payload = json!({
        "data": json!({
            "msgId": "dd_aud_2",
            "conversationId": "cid_abc",
            "conversationType": "1",
            "msgtype": "audio",
            "content": { "downloadCode": "code_a" },
            "senderStaffId": "staff_1"
        })
        .to_string()
    });
    let msg = normalize_dingtalk_payload(&payload).unwrap();
    assert_eq!(msg.content, "[voice]");
}

#[test]
fn normalize_feishu_group_with_root() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": {
                "sender_id": { "open_id": "ou_1", "user_id": "u_1" },
                "tenant_key": "t_1",
                "sender_type": "user"
            },
            "message": {
                "message_id": "om_1",
                "chat_id": "oc_1",
                "message_type": "text",
                "content": json!({ "text": "hello feishu" }).to_string(),
                "root_id": "om_root"
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.channel, ChannelKind::new(ChannelKind::FEISHU));
    assert_eq!(msg.external_message_id, "om_1");
    assert_eq!(msg.external_conversation_id, "oc_1");
    assert_eq!(msg.conversation_kind, ConversationKind::Group);
    assert_eq!(msg.content, "hello feishu");
    assert_eq!(msg.sender.id, "ou_1");
    assert_eq!(msg.root_id.as_deref(), Some("om_root"));
    assert_eq!(msg.conversation_key().as_session_key(), "feishu:default:oc_1:om_root");
}

#[test]
fn normalize_feishu_direct_and_skip_app() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_2" }, "sender_type": "user" },
            "message": {
                "message_id": "om_2",
                "chat_id": "ou_2",
                "message_type": "text",
                "content": json!({ "text": "hi" }).to_string()
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.conversation_kind, ConversationKind::Direct);

    let app_payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "bot_ou" }, "sender_type": "app" },
            "message": {
                "message_id": "om_3",
                "chat_id": "oc_1",
                "message_type": "text",
                "content": json!({ "text": "echo" }).to_string()
            }
        }
    });
    assert!(normalize_feishu_payload(&app_payload).is_err());
}

#[test]
fn normalize_feishu_appends_mention_notes() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": {
                "sender_id": { "open_id": "ou_1" },
                "sender_type": "user",
                "ava_display_name": "张三"
            },
            "message": {
                "message_id": "om_9",
                "chat_id": "oc_9",
                "message_type": "text",
                "content": json!({ "text": "@_user_1 @_user_2 在吗" }).to_string(),
                "mentions": [
                    { "key": "@_user_1", "name": "Ava", "id": { "open_id": "ou_bot" } },
                    { "key": "@_user_2", "name": "李四", "id": { "open_id": "ou_4" } }
                ]
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    // 正文保持原样（占位符不动），映射行走 mention_notes 字段。
    assert_eq!(msg.content, "@_user_1 @_user_2 在吗");
    assert!(msg
        .mention_notes
        .as_deref()
        .is_some_and(|n| n.contains("\n[提及] @_user_1 = Ava(ou_bot)")
            && n.contains("\n[提及] @_user_2 = 李四(ou_4)")));
    // 适配器注入的 ava_display_name → display_name。
    assert_eq!(msg.sender.display_name.as_deref(), Some("张三"));
}

#[test]
fn normalize_feishu_mentioned_me_matches_bot_open_id() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "ava_bot_open_id": "ou_bot",
        "ava_attachments": [
            { "kind": "image", "path": "C:\\tmp\\ava_channel_media\\om12_img.png", "mime": "image/png" }
        ],
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_12",
                "chat_id": "oc_12",
                // 图片消息无文本占位符，@ 机器人只能靠结构化比对识别。
                "message_type": "image",
                "content": json!({ "image_key": "img_v3_x" }).to_string(),
                "mentions": [
                    { "key": "@_user_1", "name": "Ava", "id": { "open_id": "ou_bot" } }
                ]
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert!(msg.mentioned_me);
    assert!(msg.mention_notes.is_some());
}

#[test]
fn normalize_feishu_mentioned_me_false_for_other_mentions() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "ava_bot_open_id": "ou_bot",
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_13",
                "chat_id": "oc_13",
                "message_type": "text",
                "content": json!({ "text": "@_user_1 在吗" }).to_string(),
                "mentions": [
                    { "key": "@_user_1", "name": "李四", "id": { "open_id": "ou_4" } }
                ]
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert!(!msg.mentioned_me);
}

#[test]
fn normalize_feishu_mention_without_open_id() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_10",
                "chat_id": "oc_10",
                "message_type": "text",
                "content": json!({ "text": "@_user_1 大家好" }).to_string(),
                "mentions": [
                    { "key": "@_user_1", "name": "所有人", "type": "all" }
                ]
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "@_user_1 大家好");
    assert_eq!(msg.mention_notes.as_deref(), Some("\n[提及] @_user_1 = 所有人"));
    assert_eq!(msg.sender.display_name, None);
}

#[test]
fn normalize_feishu_no_mentions_keeps_content() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_11",
                "chat_id": "oc_11",
                "message_type": "text",
                "content": json!({ "text": "plain" }).to_string()
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "plain");
}

#[test]
fn normalize_feishu_image_with_downloaded_attachment() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_14",
                "chat_id": "oc_14",
                "message_type": "image",
                "content": json!({ "image_key": "img_v3_x" }).to_string()
            }
        },
        "ava_attachments": [
            { "kind": "image", "path": "C:\\tmp\\ava_channel_media\\om14_img.png", "mime": "image/png" }
        ]
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "");
    assert_eq!(msg.attachments.len(), 1);
    assert_eq!(msg.attachments[0].kind, AttachmentKind::Image);
    assert_eq!(
        msg.attachments[0].local_path.as_deref(),
        Some("C:\\tmp\\ava_channel_media\\om14_img.png")
    );
    assert_eq!(msg.attachments[0].mime_type.as_deref(), Some("image/png"));
}

#[test]
fn normalize_feishu_sticker_becomes_image_placeholder() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_15",
                "chat_id": "oc_15",
                "message_type": "sticker",
                "content": json!({ "image_key": "img_v3_y" }).to_string()
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "[表情包]");
}

#[test]
fn normalize_feishu_unknown_type_keeps_message() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_16",
                "chat_id": "oc_16",
                "message_type": "share_chat",
                "content": json!({}).to_string()
            }
        }
    });
    // 未知类型不再因空内容被丢弃（此前图片等消息曾因此整体丢失）。
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "[share_chat]");
}

#[test]
fn normalize_feishu_post_pure_image_attaches_media() {
    // 纯图富文本（post 无 text 节点）：正文置空、凭附件放行（server 层拆条）。
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_17",
                "chat_id": "oc_17",
                "message_type": "post",
                "content": json!({
                    "content": [[
{ "tag": "img", "image_key": "img_v3_xxx" }
                    ]]
                }).to_string()
            }
        },
        "ava_attachments": [
            { "kind": "image", "path": "C:\\tmp\\ava_channel_media\\om17_img.png", "mime": "image/png" }
        ]
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "");
    assert_eq!(msg.message_kind, MessageKind::Image);
}

#[test]
fn normalize_feishu_post_mixed_keeps_text_and_image() {
    // 图文混排 post：文本保留，含图节点标记为 Image（供适配器下载）。
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_18",
                "chat_id": "oc_18",
                "message_type": "post",
                "content": json!({
                    "content": [[
{ "tag": "text", "text": "看这张图" },
                        { "tag": "img", "image_key": "img_v3_yyy" }
                    ]]
                }).to_string()
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "看这张图");
    assert_eq!(msg.message_kind, MessageKind::Image);
}
#[test]
fn normalize_feishu_post_nested_locale_shape() {
    let payload = json!({
        "schema": "2.0",
        "header": { "event_type": "im.message.receive_v1" },
        "event": {
            "sender": { "sender_id": { "open_id": "ou_1" }, "sender_type": "user" },
            "message": {
                "message_id": "om_19",
                "chat_id": "oc_19",
                "message_type": "post",
                "content": json!({
                    "post": { "zh_cn": { "content": [[
                        { "tag": "text", "text": "nested" }
                    ]] } } }).to_string()
            }
        }
    });
    let msg = normalize_feishu_payload(&payload).unwrap();
    assert_eq!(msg.content, "nested");
}
