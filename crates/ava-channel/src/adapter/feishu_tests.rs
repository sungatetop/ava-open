//! `feishu` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn media_mime_ext_maps_audio_and_video() {
    assert_eq!(
        FeishuAdapter::media_mime_ext("audio", None),
        ("audio/opus".to_string(), "opus".to_string())
    );
    assert_eq!(
        FeishuAdapter::media_mime_ext("video", Some("clip.mov")),
        ("video/mp4".to_string(), "mp4".to_string())
    );
}

/// 流式状态（含思考/正文累积/工具状态行）随 `clear_stream_state` 一并清理。
#[tokio::test]
async fn clear_stream_state_drops_thinking_and_answer() {
    let adapter = FeishuAdapter::new(FeishuConfig::default());
    adapter.stream_cards.lock().await.insert(
        "u1".to_string(),
        StreamState {
            card_id: "om_card".to_string(),
            backend: StreamingBackend::MessagePatch,
            ids: CardKitIds::default(),
            last_update: Instant::now(),
            started_at: Instant::now(),
            thinking: "thinking".to_string(),
            answer: "answer".to_string(),
            status_line: Some("🧩 tool".to_string()),
        },
    );
    ChannelAdapter::clear_stream_state(&adapter, "u1")
        .await
        .unwrap();
    assert!(adapter.stream_cards.lock().await.is_empty());
}

/// 工具状态行并入已有流式卡片并强制刷新；即使刷新发送失败（此处无
/// 有效凭据，token 获取失败仅 debug 日志）状态行已落状态、返回已消费。
#[tokio::test]
async fn tool_status_merges_into_stream_card() {
    let adapter = FeishuAdapter::new(FeishuConfig::default());
    adapter.stream_cards.lock().await.insert(
        "u1".to_string(),
        StreamState {
            card_id: "om_card".to_string(),
            backend: StreamingBackend::MessagePatch,
            ids: CardKitIds::default(),
            last_update: Instant::now(),
            started_at: Instant::now(),
            thinking: String::new(),
            answer: "answer".to_string(),
            status_line: None,
        },
    );
    let handled = ChannelAdapter::send_tool_status(
        &adapter,
        "u1",
        "read_file",
        Some(r#"{"path":"a.rs"}"#),
    )
    .await;
    assert!(handled);
    let cards = adapter.stream_cards.lock().await;
    let state = cards.get("u1").expect("state kept");
    assert_eq!(state.status_line.as_deref(), Some("📖 read_file: a.rs"));
}

/// 无流式卡片目标：返回未消费（分发器回退独立文本），且不残留状态。
#[tokio::test]
async fn tool_status_without_stream_card_is_not_consumed() {
    let adapter = FeishuAdapter::new(FeishuConfig::default());
    let handled =
        ChannelAdapter::send_tool_status(&adapter, "ghost", "read_file", None).await;
    assert!(!handled);
    assert!(adapter.stream_cards.lock().await.is_empty());
}

#[test]
fn media_mime_ext_refines_file_by_extension() {
    assert_eq!(
        FeishuAdapter::media_mime_ext("file", Some("年度报告.PDF")),
        ("application/pdf".to_string(), "pdf".to_string())
    );
    assert_eq!(
        FeishuAdapter::media_mime_ext("file", Some("noext")),
        ("application/octet-stream".to_string(), "bin".to_string())
    );
    assert_eq!(
        FeishuAdapter::media_mime_ext("file", Some("a.中文扩展")),
        ("application/octet-stream".to_string(), "bin".to_string())
    );
}

#[test]
fn pb_frame_roundtrip() {
    let mut frame = PbFrame {
        seq_id: 1,
        log_id: 2,
        service: 1,
        method: 1,
        headers: vec![PbHeader {
            key: "type".to_string(),
            value: "event".to_string(),
        }],
        payload: b"{}".to_vec(),
        ..Default::default()
    };
    let mut buf = Vec::new();
    frame.encode(&mut buf).unwrap();
    let decoded = PbFrame::decode(buf.as_slice()).unwrap();
    assert_eq!(decoded, frame);
    // 空载荷也正常往返
    frame.payload.clear();
    let mut buf = Vec::new();
    frame.encode(&mut buf).unwrap();
    assert_eq!(PbFrame::decode(buf.as_slice()).unwrap(), frame);
}

/// pbbp2 wire 形态的帧（service 为 varint@tag3、payload 在 tag8）必须可解码：
/// 此前 schema 将 service 定义为 string、payload 放在 tag6，导致服务端帧
/// 全部解码失败（静默吞帧），此处手拼协议字节序作为防回归锚点。
#[test]
fn pb_frame_decodes_official_wire_format() {
    // 手拼 ping 帧（pbbp2 形态）：SeqID=0, LogID=0, service=33554678(varint@3),
    // method=0(varint@4), headers=[{key:"type",value:"ping"}](len-delim@5)。
    // SeqID/LogID 为 0 时仍显式编码（0x08 0x00 / 0x10 0x00）。
    let mut bytes: Vec<u8> = vec![0x08, 0x00, 0x10, 0x00, 0x18];
    // varint(33554678)
    let mut v = 33554678u64;
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            bytes.push(byte);
            break;
        }
        bytes.push(byte | 0x80);
    }
    // method=0（tag4 varint）
    bytes.extend([0x20, 0x00]);
    // headers（tag5 len-delim）：key="type"（tag1 str）value="ping"（tag2 str）
    let header = [0x0a, 0x04, b't', b'y', b'p', b'e', 0x12, 0x04, b'p', b'i', b'n', b'g'];
    bytes.extend([0x2a, header.len() as u8]);
    bytes.extend(header);

    let frame = PbFrame::decode(bytes.as_slice()).unwrap();
    assert_eq!(frame.service, 33554678);
    assert_eq!(frame.method, 0);
    assert_eq!(frame.headers.len(), 1);
    assert_eq!(frame.headers[0].key, "type");
    assert_eq!(frame.headers[0].value, "ping");
}
