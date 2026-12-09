//! `realtime` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use axum::extract::State;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use std::sync::{Arc, Mutex};

/// Mock 上游捕获的客户端事件（type 序列 + 全量 JSON）。
#[derive(Default)]
struct Captured {
    types: Vec<String>,
    bodies: Vec<Value>,
}

/// 启动 mock 上游：`session.update` → session.updated；`append` → partial；
/// `commit` → completed 终稿。返回 `ws://<addr>/v1` 与捕获句柄。
async fn spawn_mock_upstream() -> (String, Arc<Mutex<Captured>>) {
    let captured: Arc<Mutex<Captured>> = Arc::default();
    async fn ws_mock(
        State(captured): State<Arc<Mutex<Captured>>>,
        ws: WebSocketUpgrade,
    ) -> axum::response::Response {
        ws.on_upgrade(move |socket| serve_mock(socket, captured))
    }
    async fn serve_mock(socket: WebSocket, captured: Arc<Mutex<Captured>>) {
        let (mut tx, mut rx) = socket.split();
        while let Some(Ok(msg)) = rx.next().await {
            let WsMessage::Text(text) = msg else { continue };
            let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let ty = body["type"].as_str().unwrap_or("").to_owned();
            {
                let mut slot = captured.lock().unwrap();
                slot.types.push(ty.clone());
                slot.bodies.push(body);
            }
            let reply = match ty.as_str() {
                "session.update" => json!({ "type": "session.updated" }),
                "input_audio_buffer.append" => json!({
                    "type": "conversation.item.input_audio_transcription.partial",
                    "transcript": "你",
                }),
                "input_audio_buffer.commit" => json!({
                    "type": "conversation.item.input_audio_transcription.completed",
                    "transcript": "你好，开会",
                }),
                _ => continue,
            };
            let _ = tx.send(WsMessage::Text(reply.to_string().into())).await;
        }
    }
    let app = axum::Router::new()
        .route("/v1/realtime", axum::routing::get(ws_mock))
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
    (format!("ws://{addr}/v1"), captured)
}

/// 轮询 poll_event 直到匹配（10ms × 100 次 ≈ 1s 上限）。
async fn wait_event(
    session: &mut DashRealtimeSession,
    pred: impl Fn(&RealtimeEvent) -> bool,
) -> Option<RealtimeEvent> {
    for _ in 0..100 {
        if let Some(event) = session.poll_event() {
            if pred(&event) {
                return Some(event);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    None
}

/// mock 上游：接受握手后立即带原因关闭（验证写半失败时透传上游原因而非协议错误）。
async fn spawn_closing_upstream(reason: &'static str) -> String {
    async fn close_immediately(
        reason: &'static str,
        ws: WebSocketUpgrade,
    ) -> axum::response::Response {
        ws.on_upgrade(move |socket| async move {
            let mut socket = socket;
            let _ = socket
                .send(WsMessage::Close(Some(axum::extract::ws::CloseFrame {
                    code: 1011,
                    reason: reason.into(),
                })))
                .await;
            // 留出时间让客户端 reader 消费 Close 帧，再拆除 socket；
            // 立即关闭会以 RST 丢弃客户端未读的 close 帧字节（Windows 10053）。
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        })
    }
    let app = axum::Router::new().route(
        "/v1/realtime",
        axum::routing::get(move |ws: WebSocketUpgrade| close_immediately(reason, ws)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
    format!("ws://{addr}/v1")
}

#[tokio::test]
async fn upstream_close_surfaces_reason_on_write() {
    let reason = "The free tier of the model has been exhausted";
    let base = spawn_closing_upstream(reason).await;
    let mut session = realtime(&base)
        .start(&RealtimeOptions {
            model: "qwen3-asr-flash-realtime".into(),
            language: None,
        })
        .await
        .unwrap();
    // reader 消费上游 Close 帧后写半才被拒；期间 push 可能先收到 IO/协议错误，
    // 重试直到错误带上上游原因（最长约 1s）。
    let mut last = String::from("push unexpectedly kept succeeding");
    for _ in 0..100 {
        if let Err(e) = session.push_audio(vec![0x01]).await {
            last = e.to_string();
            if last.contains(reason) {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(last.contains(reason), "expected upstream close reason, got: {last}");
    assert!(!last.contains("Sending after closing"), "protocol error must not leak: {last}");
}

#[tokio::test]
async fn session_roundtrip_push_partial_and_finish_final() {
    let (base, captured) = spawn_mock_upstream().await;
    let mut session = realtime(&base)
        .start(&RealtimeOptions {
            model: "qwen3-asr-flash-realtime".into(),
            language: Some("zh".into()),
        })
        .await
        .unwrap();

    session.push_audio(vec![0x01, 0x02, 0x03]).await.unwrap();
    let event = wait_event(&mut session, |e| matches!(e, RealtimeEvent::Partial { .. })).await;
    assert_eq!(event, Some(RealtimeEvent::Partial { text: "你".into() }));

    let text = session.finish().await.unwrap();
    assert_eq!(text, "你好，开会");

    let slot = captured.lock().unwrap();
    assert_eq!(
        slot.types,
        vec!["session.update", "input_audio_buffer.append", "input_audio_buffer.commit"]
    );
    assert_eq!(slot.bodies[0]["session"]["input_audio_format"], "pcm16");
    assert_eq!(
        slot.bodies[0]["session"]["input_audio_transcription"]["model"],
        "qwen3-asr-flash-realtime"
    );
    assert_eq!(slot.bodies[0]["session"]["input_audio_transcription"]["language"], "zh");
    assert_eq!(slot.bodies[0]["session"]["turn_detection"]["type"], "server_vad");
    assert_eq!(slot.bodies[1]["audio"], BASE64.encode(vec![0x01, 0x02, 0x03]));
}

#[tokio::test]
async fn language_omitted_when_auto() {
    let (base, captured) = spawn_mock_upstream().await;
    realtime(&base)
        .start(&RealtimeOptions { model: "m1".into(), language: None })
        .await
        .unwrap();
    // 等 session.update 落到 mock。
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let slot = captured.lock().unwrap();
    assert_eq!(slot.types, vec!["session.update"]);
    assert!(slot.bodies[0]["session"]["input_audio_transcription"].get("language").is_none());
}

#[test]
fn parse_upstream_events() {
    assert_eq!(
        parse_upstream_event(
            r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"你好"}"#
        ),
        Some(RealtimeEvent::Final { text: "你好".into() })
    );
    assert_eq!(
        parse_upstream_event(
            r#"{"type":"conversation.item.input_audio_transcription.partial","transcript":"你"}"#
        ),
        Some(RealtimeEvent::Partial { text: "你".into() })
    );
    assert_eq!(
        parse_upstream_event(r#"{"type":"input_audio_buffer.speech_started"}"#),
        Some(RealtimeEvent::SpeechStarted)
    );
    assert_eq!(
        parse_upstream_event(r#"{"type":"error","error":{"message":"bad request"}}"#),
        Some(RealtimeEvent::Error { message: "bad request".into() })
    );
    assert_eq!(
        parse_upstream_event(
            r#"{"type":"conversation.item.input_audio_transcription.failed","error":{"message":"no audio"}}"#
        ),
        Some(RealtimeEvent::Error { message: "no audio".into() })
    );
    assert_eq!(parse_upstream_event(r#"{"type":"session.created"}"#), None);
    assert_eq!(parse_upstream_event("not json"), None);
}

#[test]
fn http_to_ws_and_model_encoding() {
    assert_eq!(
        http_to_ws("https://dashscope.aliyuncs.com/compatible-mode/v1/"),
        "wss://dashscope.aliyuncs.com/compatible-mode/v1"
    );
    assert_eq!(http_to_ws("http://127.0.0.1:8080/v1"), "ws://127.0.0.1:8080/v1");
    assert_eq!(http_to_ws("ws://x/y"), "ws://x/y");
    // DashScope compatible-mode REST 网关归一为 Realtime 的 api-ws 网关。
    assert_eq!(
        realtime_ws_base("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        "wss://dashscope.aliyuncs.com/api-ws/v1"
    );
    // 非 compatible-mode 路径（OpenAI 兼容 Realtime 同源网关）保持不变。
    assert_eq!(realtime_ws_base("https://api.openai.com/v1"), "wss://api.openai.com/v1");
    assert!(DashRealtime::new("https://x/v1", "k", "").is_err());
    let realtime = DashRealtime::new("https://x/v1/", "k", "a b").unwrap();
    assert!(realtime.endpoint.ends_with("realtime?model=a%20b"));
    let dash = DashRealtime::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "k",
        "qwen3-asr-flash-realtime",
    )
    .unwrap();
    assert_eq!(
        dash.endpoint,
        "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen3-asr-flash-realtime"
    );
}

fn realtime(base: &str) -> DashRealtime {
    DashRealtime::new(base, "test-key", "qwen3-asr-flash-realtime").unwrap()
}

/// DashScope 真实连通性冒烟（默认忽略，需要网络与真实密钥）：
/// - `DASHSCOPE_API_KEY`：DashScope 密钥；
/// - `STT_SMOKE_WAV`：16kHz 单声道 PCM16 WAV 冒烟音频（data chunk 裸 PCM 直推）。
/// 运行：`cargo test -p ava-audio dashscope_live_smoke -- --ignored --nocapture`
#[tokio::test]
#[ignore = "requires DASHSCOPE_API_KEY + STT_SMOKE_WAV + network access"]
async fn dashscope_live_smoke() {
    let key = std::env::var("DASHSCOPE_API_KEY").unwrap_or_default();
    assert!(!key.is_empty(), "set DASHSCOPE_API_KEY to run the live smoke");
    let wav = std::fs::read(std::env::var("STT_SMOKE_WAV").unwrap_or_default()).expect("read smoke wav");
    // 定位 data chunk 提取裸 PCM。
    let mut pos = 12;
    let pcm = loop {
        assert!(pos + 8 <= wav.len(), "no data chunk");
        let id = &wav[pos..pos + 4];
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if id == b"data" {
            break &wav[pos + 8..pos + 8 + size];
        }
        pos += 8 + size + (size % 2);
    };

    let realtime = DashRealtime::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        key,
        "qwen3-asr-flash-realtime",
    )
    .unwrap();
    let mut session = realtime
        .start(&RealtimeOptions {
            model: "qwen3-asr-flash-realtime".into(),
            language: Some("zh".into()),
        })
        .await
        .expect("start realtime session");

    let mut offset = 0;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        assert!(tokio::time::Instant::now() < deadline, "live smoke timeout");
        if offset < pcm.len() {
            let end = (offset + 3200).min(pcm.len());
            session.push_audio(pcm[offset..end].to_vec()).await.expect("push audio");
            offset = end;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        match session.poll_event() {
            Some(RealtimeEvent::Final { text }) => {
                println!("final: {text}");
                assert!(!text.trim().is_empty(), "final transcript is empty");
                return;
            }
            Some(event) => println!("event: {event:?}"),
            None if offset >= pcm.len() => {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            None => {}
        }
    }
}
