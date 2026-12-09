//! `dingtalk_stream` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

/// 按 §5.3 约定：temp_dir + 进程 id 隔离，测试结束清理。
fn temp_seen_file(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_dingtalk_seen_{}_{tag}.json", std::process::id()))
}

fn sample_msg() -> Value {
    json!({
        "msgId": "msg_1",
        "conversationId": "cidABC",
        "createAt": "1700000000000",
        "msgtype": "text",
        "text": { "content": "你好" },
    })
}

#[test]
fn backoff_delay_grows_and_caps_at_60s() {
    // attempt 0 无 jitter = 1s；attempt 3 + 500ms jitter = 8.5s。
    assert_eq!(backoff_delay(0, 0), Duration::from_millis(1000));
    assert_eq!(backoff_delay(3, 500), Duration::from_millis(8500));
    // 上限 60s（含 jitter）；大 attempt 不溢出。
    assert_eq!(backoff_delay(10, 1000), Duration::from_millis(60_000));
    assert_eq!(backoff_delay(31, 999), Duration::from_millis(60_000));
    assert_eq!(backoff_delay(40, 999), Duration::from_millis(60_000));
}

#[test]
fn seen_keys_build_id_and_fingerprint() {
    let keys = seen_keys(&sample_msg(), "delivery_9");
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], "id:msg_1");
    assert!(keys[1].starts_with("fp:"));
    // msgId 缺失时回退 delivery messageId。
    let mut no_id = sample_msg();
    no_id["msgId"] = json!("");
    let keys = seen_keys(&no_id, "delivery_9");
    assert_eq!(keys[0], "id:delivery_9");
    // 同参数指纹稳定。
    assert_eq!(seen_keys(&sample_msg(), "d"), seen_keys(&sample_msg(), "d"));
}

#[test]
fn seen_store_suppresses_redelivery_by_both_keys() {
    let path = temp_seen_file("dual");
    let mut store = SeenStore::open(path.clone());
    // 首见不判重。
    assert!(!store.check_and_mark(&sample_msg(), "d0", 1_000));
    // 同 msgId、换 delivery id（网关重投形态一）。
    assert!(store.check_and_mark(&sample_msg(), "d1", 2_000));
    // 换 msgId 但内容指纹一致（网关重投形态二）。
    let mut redelivered = sample_msg();
    redelivered["msgId"] = json!("msg_2");
    assert!(store.check_and_mark(&redelivered, "d2", 3_000));
    // 内容变化 → 双键皆新 → 不判重。
    let mut fresh = sample_msg();
    fresh["msgId"] = json!("msg_3");
    fresh["text"]["content"] = json!("新消息");
    assert!(!store.check_and_mark(&fresh, "d3", 4_000));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seen_store_expires_after_ttl() {
    let path = temp_seen_file("ttl");
    let mut store = SeenStore::open(path.clone());
    assert!(!store.check_and_mark(&sample_msg(), "d0", 1_000));
    // TTL 内判重（注意每次判定都会刷新登记时刻，滑动窗口语义）。
    assert!(store.check_and_mark(&sample_msg(), "d1", SEEN_TTL_MS - 1));
    // 独立消息（登记后不再触碰）超过 TTL 后不再判重。
    let mut old = sample_msg();
    old["msgId"] = json!("msg_old");
    old["text"]["content"] = json!("更早的另一条消息");
    assert!(!store.check_and_mark(&old, "d2", 1_000));
    assert!(!store.check_and_mark(&old, "d3", SEEN_TTL_MS + 2_000));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seen_store_survives_restart() {
    let path = temp_seen_file("persist");
    {
        let mut store = SeenStore::open(path.clone());
        assert!(!store.check_and_mark(&sample_msg(), "d0", 1_000));
    }
    // 重开（模拟重启）后凭磁盘记录判重。
    let mut reopened = SeenStore::open(path.clone());
    assert!(reopened.check_and_mark(&sample_msg(), "d1", 2_000));
    // 文件损坏/缺失从空表起步，不 panic。
    let mut broken = SeenStore::open(path.with_extension("missing"));
    assert!(!broken.check_and_mark(&sample_msg(), "d0", 1_000));
    let _ = std::fs::remove_file(&path);
}

// --- 入站防御（normalize_inbound_shape） ---

#[test]
fn normalize_drops_unknown_conversation_type() {
    let mut data = sample_msg();
    data["conversationType"] = json!("3");
    assert!(matches!(
        normalize_inbound_shape(&mut data),
        InboundDefense::Drop
    ));
    // 缺失同判丢弃。
    let mut missing = json!({ "msgId": "m", "msgtype": "text", "text": { "content": "hi" } });
    assert!(matches!(
        normalize_inbound_shape(&mut missing),
        InboundDefense::Drop
    ));
}

#[test]
fn normalize_parses_string_content() {
    // content 双形态：JSON 字符串防御。
    let mut data = json!({
        "msgId": "m1",
        "conversationType": "2",
        "msgtype": "picture",
        "content": r#"{"downloadCode":"dc_1"}"#,
    });
    assert!(matches!(
        normalize_inbound_shape(&mut data),
        InboundDefense::Continue
    ));
    assert_eq!(data["content"]["downloadCode"], json!("dc_1"));
    // 非 JSON 字符串视同缺失 → picture 无下载码 → unsupported。
    let mut bad = json!({
        "msgId": "m2",
        "conversationType": "1",
        "msgtype": "picture",
        "content": "not-json",
    });
    assert!(matches!(
        normalize_inbound_shape(&mut bad),
        InboundDefense::Unsupported
    ));
}

#[test]
fn normalize_rewrites_rich_text_parts() {
    // richText：文本 trim 后 '\n' 连接（单项化）、图片 downloadCode 原序
    // 收敛为 downloadCodes。
    let mut data = json!({
        "msgId": "m1",
        "conversationType": "1",
        "msgtype": "richText",
        "content": { "richText": [
            { "text": "  第一段 " },
            { "downloadCode": "dc_a" },
            { "text": "第二段" },
            { "downloadCode": "dc_b" },
        ] },
    });
    assert!(matches!(
        normalize_inbound_shape(&mut data),
        InboundDefense::Continue
    ));
    assert_eq!(
        data["content"]["richText"],
        json!([{ "text": "第一段\n第二段" }])
    );
    assert_eq!(
        data["content"]["downloadCodes"],
        json!(["dc_a", "dc_b"])
    );
}

#[test]
fn normalize_flags_unsupported_shapes() {
    // 空文本 text 消息 → unsupported。
    let mut empty_text = json!({
        "msgId": "m1", "conversationType": "1", "msgtype": "text",
        "text": { "content": "   " },
    });
    assert!(matches!(
        normalize_inbound_shape(&mut empty_text),
        InboundDefense::Unsupported
    ));
    // 无下载码的 file → unsupported（ava 超集语义：有码则继续媒体链路）。
    let mut no_code_file = json!({
        "msgId": "m2", "conversationType": "1", "msgtype": "file",
        "content": { "fileName": "a.pdf" },
    });
    assert!(matches!(
        normalize_inbound_shape(&mut no_code_file),
        InboundDefense::Unsupported
    ));
    // richText 缺数组 → unsupported。
    let mut no_rich = json!({
        "msgId": "m3", "conversationType": "2", "msgtype": "richText",
        "content": {},
    });
    assert!(matches!(
        normalize_inbound_shape(&mut no_rich),
        InboundDefense::Unsupported
    ));
}

#[test]
fn normalize_keeps_processable_media_and_trims_text() {
    // 语音仅识别转写（无下载码）→ 继续（正文走 ASR）。
    let mut voice = json!({
        "msgId": "m1", "conversationType": "1", "msgtype": "audio",
        "content": { "recognition": " 明天开会 " },
    });
    assert!(matches!(
        normalize_inbound_shape(&mut voice),
        InboundDefense::Continue
    ));
    // text 消息 trim 写回。
    let mut text = json!({
        "msgId": "m2", "conversationType": "2", "msgtype": "text",
        "text": { "content": "  你好  " },
    });
    assert!(matches!(
        normalize_inbound_shape(&mut text),
        InboundDefense::Continue
    ));
    assert_eq!(text["text"]["content"], json!("你好"));
}

#[test]
fn unsupported_receipt_text_maps_msgtype_names() {
    assert_eq!(
        unsupported_receipt_text("file"),
        "📎 暂不支持处理 文件消息，请用文字粘贴关键内容。"
    );
    assert_eq!(
        unsupported_receipt_text("audio"),
        "📎 暂不支持处理 语音消息，请用文字描述。"
    );
    assert_eq!(
        unsupported_receipt_text("video"),
        "📎 暂不支持处理 视频消息，请用文字描述。"
    );
    assert_eq!(
        unsupported_receipt_text("todo"),
        "📎 暂不支持处理 该类型（todo）消息，请用文字描述。"
    );
}
