//! `dingtalk` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn dt_media_mime_sniffs_image_magic() {
    let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    assert_eq!(
        dt_media_mime("image", &png, None),
        ("image/png".to_string(), "png".to_string())
    );
    let jpeg = [0xFFu8, 0xD8, 0xFF, 0xE0];
    assert_eq!(
        dt_media_mime("image", &jpeg, None),
        ("image/jpeg".to_string(), "jpeg".to_string())
    );
    // 无法识别的魔数兜底 jpeg（ext 随 mime 前缀推导）。
    assert_eq!(
        dt_media_mime("image", &[0x00, 0x01], None),
        ("image/jpeg".to_string(), "jpeg".to_string())
    );
}

#[test]
fn dt_media_mime_audio_video_and_file() {
    assert_eq!(
        dt_media_mime("audio", &[], None),
        ("audio/amr".to_string(), "amr".to_string())
    );
    assert_eq!(
        dt_media_mime("video", &[], None),
        ("video/mp4".to_string(), "mp4".to_string())
    );
    assert_eq!(
        dt_media_mime("file", &[], Some("报价单.PDF")),
        ("application/pdf".to_string(), "pdf".to_string())
    );
    assert_eq!(
        dt_media_mime("file", &[], None),
        ("application/octet-stream".to_string(), "bin".to_string())
    );
}

#[tokio::test]
async fn inject_skips_non_media_message() {
    let http = reqwest::Client::new();
    let cache: Arc<Mutex<Option<(String, Instant)>>> = Arc::new(Mutex::new(None));
    let mut val = json!({
        "specVersion": "1.0",
        "type": "CALLBACK",
        "headers": { "messageId": "m1" },
        "data": json!({
            "msgId": "m1",
            "conversationType": "1",
            "msgtype": "text",
            "content": { "text": "hi" }
        })
        .to_string(),
    });
    let before = val["data"].clone();
    inject_dingtalk_media(&http, "cid", "sec", &cache, &mut val).await;
    assert_eq!(val["data"], before, "非媒体消息不应改写 data");
}

#[tokio::test]
async fn inject_skips_group_audio() {
    let http = reqwest::Client::new();
    let cache: Arc<Mutex<Option<(String, Instant)>>> = Arc::new(Mutex::new(None));
    let mut val = json!({
        "specVersion": "1.0",
        "type": "CALLBACK",
        "headers": { "messageId": "m2" },
        "data": json!({
            "msgId": "m2",
            "conversationType": "2",
            "msgtype": "audio",
            "content": { "downloadCode": "code_a" }
        })
        .to_string(),
    });
    let before = val["data"].clone();
    // 群聊音/视频/文件平台本就收不到，应在任何网络动作前跳过。
    inject_dingtalk_media(&http, "cid", "sec", &cache, &mut val).await;
    assert_eq!(val["data"], before, "群聊 audio 不应触发下载");
}

#[tokio::test]
async fn learn_robot_code_writes_conversation_and_sender_keys() {
    let map: Arc<Mutex<HashMap<String, DingTalkTarget>>> = Arc::new(Mutex::new(HashMap::new()));
    let payload = json!({
        "data": json!({
            "msgId": "m1",
            "conversationId": "cidABC==",
            "conversationType": "2",
            "senderStaffId": "staff1",
            "robotCode": "dingXX99",
            "sessionWebhook": "https://oapi.dingtalk.com/robot/sendBySession?session=x",
            "sessionWebhookExpiredTime": 4102444800000_i64
        })
        .to_string(),
    });
    learn_robot_code(&map, "dingAPP", &payload).await;
    let guard = map.lock().await;
    // 群聊按 conversationId、单聊按 senderStaffId 两条发送路径均可回查。
    let learned = guard.get("cidABC==").expect("conversationId 键应写入");
    // 整体相等断言（learned_at 为时间戳字段：回填归一后另断言新鲜度）。
    assert_eq!(
        learned,
        &DingTalkTarget {
            robot_code: "dingXX99".into(),
            conversation_type: Some("2".into()),
            sender_staff_id: Some("staff1".into()),
            session_webhook: Some("https://oapi.dingtalk.com/robot/sendBySession?session=x".into()),
            webhook_expired_ms: Some(4102444800000),
            learned_at: learned.learned_at,
        }
    );
    assert!(learned.learned_at.elapsed() < Duration::from_secs(5));
    assert_eq!(guard.get("staff1"), Some(learned));
}

#[tokio::test]
async fn learn_robot_code_skips_missing_or_blank() {
    let map: Arc<Mutex<HashMap<String, DingTalkTarget>>> = Arc::new(Mutex::new(HashMap::new()));
    let no_field = json!({ "data": json!({ "msgId": "m1", "conversationId": "cidA" }).to_string() });
    learn_robot_code(&map, "dingAPP", &no_field).await;
    let blank = json!({ "data": json!({ "msgId": "m2", "conversationId": "cidA", "robotCode": "" }).to_string() });
    learn_robot_code(&map, "dingAPP", &blank).await;
    assert!(map.lock().await.is_empty(), "缺失或空 robotCode 不应写入映射");
}

#[tokio::test]
async fn is_group_prefers_learned_type_over_cid_prefix() {
    // 单聊 conversationId 同以 `cid` 开头：前缀猜测判群，学习记录判单。
    let direct = DingTalkTarget {
        robot_code: "r".into(),
        conversation_type: Some("1".into()),
        sender_staff_id: Some("staff1".into()),
        ..DingTalkTarget::default()
    };
    assert!(!DingTalkTarget::is_group("cidABC==", Some(&direct)));
    let group = DingTalkTarget {
        conversation_type: Some("2".into()),
        ..direct
    };
    assert!(DingTalkTarget::is_group("cidABC==", Some(&group)));
    // 无学习记录回退前缀猜测（主动推送兜底）。
    assert!(DingTalkTarget::is_group("cidABC==", None));
    assert!(!DingTalkTarget::is_group("staff1", None));
}

#[tokio::test]
async fn update_card_rejects_empty_message_id() {
    // sessionWebhook 直发的单聊 markdown 收据为空串（无卡片实例）：
    // 必须立即报错（不发网络请求），让 `send_end` 回退直发全文，
    // 而不是拿空 bizId 打平台侧产生幻觉成功吞掉最终回复。
    let adapter = DingTalkAdapter::new(DingTalkConfig::default());
    let err = ChannelAdapter::update_card(&adapter, "", json!({ "title": "Ava" }))
        .await
        .expect_err("空 message id 应快速失败");
    assert!(err.to_string().contains("empty message id"));
}

#[test]
fn session_webhook_body_maps_text_and_markdown_only() {
    let text = session_webhook_body("sampleText", &json!({ "content": "你好" }));
    assert_eq!(
        text,
        Some(json!({ "msgtype": "text", "text": { "content": "你好" } }))
    );
    // sampleMarkdown 参数即流式降级卡片 {title, text}，与 webhook 同形；
    // title 取正文首行摘要（G12），无首行可摘要时回退传入 title。
    let md = session_webhook_body(
        "sampleMarkdown",
        &json!({ "title": "Ava", "text": "**答案**" }),
    );
    assert_eq!(
        md,
        Some(json!({
            "msgtype": "markdown",
            "markdown": { "title": "答案", "text": "**答案**" },
        }))
    );
    // 卡片类等 msgKey 不适用 → 走 robot API。
    assert_eq!(
        session_webhook_body("sampleImageMsg", &json!({ "mediaId": "m" })),
        None
    );
}

#[test]
fn with_utf8_bom_prepends_once() {
    // 无 BOM：补前缀（"# 标题" 的 UTF-8 字节）；已有 BOM：原样返回。
    assert_eq!(
        with_utf8_bom(b"# \xE6\xA0\x87\xE9\xA2\x98".to_vec()),
        b"\xEF\xBB\xBF# \xE6\xA0\x87\xE9\xA2\x98"
    );
    let with_bom = b"\xEF\xBB\xBFcontent".to_vec();
    assert_eq!(with_utf8_bom(with_bom.clone()), with_bom);
}

#[test]
fn markdown_summary_strips_prefix_and_wrap_markers() {
    // 行首标记（#{1,6} / > / - / + 后随空白）。
    assert_eq!(markdown_summary("# 标题\n\n正文", "F"), "标题");
    assert_eq!(markdown_summary("###### 深标题", "F"), "深标题");
    assert_eq!(markdown_summary("> 引用行", "F"), "引用行");
    assert_eq!(markdown_summary("- 列表项", "F"), "列表项");
    assert_eq!(markdown_summary("+ 列表项", "F"), "列表项");
    // 无空白跟随不剥离（\s+ 语义）。
    assert_eq!(markdown_summary("#标签", "F"), "#标签");
    assert_eq!(markdown_summary("###", "F"), "F");
    // 成对包裹标记（长标记优先于短标记）。
    assert_eq!(markdown_summary("**加粗**", "F"), "加粗");
    assert_eq!(markdown_summary("__下划线__", "F"), "下划线");
    assert_eq!(markdown_summary("~~删除~~", "F"), "删除");
    assert_eq!(markdown_summary("`code`", "F"), "code");
    assert_eq!(markdown_summary("*斜体*", "F"), "斜体");
    // 普通文本原样；首个非空行生效。
    assert_eq!(markdown_summary("普通文本", "F"), "普通文本");
    assert_eq!(markdown_summary("\n  \n第二行才是首个非空", "F"), "第二行才是首个非空");
    // 全空白 → fallback。
    assert_eq!(markdown_summary("\n \n", "F"), "F");
}

#[tokio::test]
async fn emotion_state_registers_once_and_take_clears() {
    // 活跃表情映射：同目标仅登记一次（防重复贴触发用户推送）；取走即
    // 清理，二次取走为空（recall 幂等）。
    let adapter = DingTalkAdapter::new(DingTalkConfig::default());
    assert!(adapter.register_emotion("cidA", "msg1").await);
    assert!(!adapter.register_emotion("cidA", "msg2").await, "同目标二次登记应跳过");
    assert!(adapter.register_emotion("cidB", "msg3").await, "不同目标各自登记");
    assert_eq!(adapter.take_emotion("cidA").await, Some("msg1".to_string()));
    assert_eq!(adapter.take_emotion("cidA").await, None);
    assert!(!adapter.active_emotions.lock().await.contains_key("cidA"));
}

#[tokio::test]
async fn add_typing_reaction_gate_early_returns_without_state() {
    // 开关关闭 / 空参数：钩子早退，不登记状态（也不触达网络）。
    let off = DingTalkAdapter::new(super::DingTalkConfig {
        emotion_first_response: false,
        ..super::DingTalkConfig::default()
    });
    ChannelAdapter::add_typing_reaction(&off, "cidB", "msg2").await.unwrap();
    assert!(!off.active_emotions.lock().await.contains_key("cidB"));
    let adapter = DingTalkAdapter::new(DingTalkConfig::default());
    ChannelAdapter::add_typing_reaction(&adapter, "", "msg3").await.unwrap();
    ChannelAdapter::add_typing_reaction(&adapter, "cidC", "").await.unwrap();
    assert!(adapter.active_emotions.lock().await.is_empty());
    // 无活跃表情时 remove 静默成功（不触达网络）。
    ChannelAdapter::remove_typing_reaction(&adapter, "cidMissing").await.unwrap();
}

#[test]
fn active_session_webhook_respects_expiry() {
    // 显式失效时间在将来 → 有效。
    let fresh = DingTalkTarget {
        session_webhook: Some("https://w".into()),
        webhook_expired_ms: Some(system_now_ms() + 60_000),
        ..DingTalkTarget::default()
    };
    assert_eq!(fresh.active_session_webhook(), Some("https://w"));
    // 显式失效时间已过 → 不可用。
    let expired = DingTalkTarget {
        webhook_expired_ms: Some(system_now_ms() - 1),
        ..fresh
    };
    assert_eq!(expired.active_session_webhook(), None);
    // 无显式失效时间：学习时刻起 55min 兜底有效。
    let no_exp = DingTalkTarget {
        session_webhook: Some("https://w".into()),
        learned_at: Instant::now(),
        ..DingTalkTarget::default()
    };
    assert_eq!(no_exp.active_session_webhook(), Some("https://w"));
    let stale = DingTalkTarget {
        learned_at: Instant::now() - WEBHOOK_FALLBACK_TTL - Duration::from_secs(1),
        ..no_exp
    };
    assert_eq!(stale.active_session_webhook(), None);
    // 空 webhook 视同缺失。
    let blank = DingTalkTarget {
        session_webhook: Some(String::new()),
        learned_at: Instant::now(),
        ..DingTalkTarget::default()
    };
    assert_eq!(blank.active_session_webhook(), None);
}
