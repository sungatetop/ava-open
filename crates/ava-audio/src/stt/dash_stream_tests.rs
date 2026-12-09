//! `dash_stream` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use axum::extract::State;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use std::sync::Mutex;

/// Mock 上游捕获：控制动作序列 + 全量 JSON + binary 帧统计。
#[derive(Default)]
struct Captured {
    actions: Vec<String>,
    bodies: Vec<Value>,
    binary_frames: Vec<usize>,
}

/// 启动 mock 上游（`/v1/inference/`）：run-task → task-started；binary → partial；
/// finish-task → 句终稿。返回 base 与捕获句柄。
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
            match msg {
                WsMessage::Text(text) => {
                    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    let action = body["header"]["action"].as_str().unwrap_or("").to_owned();
                    {
                        let mut slot = captured.lock().unwrap();
                        slot.actions.push(action.clone());
                        slot.bodies.push(body.clone());
                    }
                    let reply = match action.as_str() {
                        "run-task" => json!({
                            "header": { "task_id": body["header"]["task_id"], "event": "task-started" },
                            "payload": {},
                        }),
                        "finish-task" => json!({
                            "header": { "event": "result-generated" },
                            "payload": { "output": { "sentence": {
                                "text": "你好，开会", "sentence_end": true } } },
                        }),
                        _ => continue,
                    };
                    let _ = tx.send(WsMessage::Text(reply.to_string().into())).await;
                }
                WsMessage::Binary(data) => {
                    {
                        let mut slot = captured.lock().unwrap();
                        slot.binary_frames.push(data.len());
                    }
                    let reply = json!({
                        "header": { "event": "result-generated" },
                        "payload": { "output": { "sentence": {
                            "text": "你", "sentence_end": false } } },
                    });
                    let _ = tx.send(WsMessage::Text(reply.to_string().into())).await;
                }
                _ => {}
            }
        }
    }
    let app = axum::Router::new()
        .route("/v1/inference/", axum::routing::get(ws_mock))
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
    (format!("ws://{addr}/v1"), captured)
}

/// mock 上游：run-task 后直接 task-failed（验证 start 失败透传错误消息）。
async fn spawn_failing_upstream(message: &'static str) -> String {
    async fn fail_task(
        message: &'static str,
        ws: WebSocketUpgrade,
    ) -> axum::response::Response {
        ws.on_upgrade(move |socket| async move {
            let mut socket = socket;
            let reply = json!({
                "header": { "event": "task-failed", "error_code": "Model.NotFound",
                            "error_message": message },
                "payload": {},
            });
            let _ = socket.send(WsMessage::Text(reply.to_string().into())).await;
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        })
    }
    let app = axum::Router::new().route(
        "/v1/inference/",
        axum::routing::get(move |ws: WebSocketUpgrade| fail_task(message, ws)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
    format!("ws://{addr}/v1")
}

/// 轮询 poll_event 直到匹配（10ms × 100 次 ≈ 1s 上限）。
async fn wait_event(
    session: &mut DashStreamSession,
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

fn stream(base: &str) -> DashStreamRealtime {
    DashStreamRealtime::new(base, "test-key").unwrap()
}

#[tokio::test]
async fn run_task_binary_uplink_and_finish_final() {
    let (base, captured) = spawn_mock_upstream().await;
    let mut session = stream(&base)
        .start(&RealtimeOptions {
            model: "qwen-audio-3.0-asr-flash-streaming".into(),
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
    // 音频必须走裸 binary 帧（非 base64 文本），控制指令为 text 帧。
    assert_eq!(slot.actions, vec!["run-task", "finish-task"]);
    assert_eq!(slot.binary_frames, vec![3]);
    let run_task = &slot.bodies[0];
    assert_eq!(run_task["header"]["action"], "run-task");
    assert_eq!(run_task["header"]["streaming"], "duplex");
    assert_eq!(run_task["payload"]["task_group"], "audio");
    assert_eq!(run_task["payload"]["task"], "asr");
    assert_eq!(run_task["payload"]["function"], "recognition");
    assert_eq!(run_task["payload"]["model"], "qwen-audio-3.0-asr-flash-streaming");
    assert_eq!(run_task["payload"]["parameters"]["format"], "pcm");
    assert_eq!(run_task["payload"]["parameters"]["sample_rate"], 16000);
    assert_eq!(run_task["payload"]["parameters"]["language_hints"], json!(["zh"]));
    let finish_task = &slot.bodies[1];
    assert_eq!(finish_task["header"]["action"], "finish-task");
    assert_eq!(finish_task["header"]["streaming"], "duplex");
    assert_eq!(finish_task["payload"]["input"], json!({}));
}

#[tokio::test]
async fn language_hints_omitted_when_auto() {
    let (base, captured) = spawn_mock_upstream().await;
    stream(&base)
        .start(&RealtimeOptions { model: "m1".into(), language: None })
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let slot = captured.lock().unwrap();
    assert_eq!(slot.actions, vec!["run-task"]);
    assert!(slot.bodies[0]["payload"]["parameters"].get("language_hints").is_none());
}

#[tokio::test]
async fn start_fails_with_task_failed_message() {
    let base = spawn_failing_upstream("Model not found").await;
    let err = match stream(&base)
        .start(&RealtimeOptions { model: "m1".into(), language: None })
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("expected start failure on task-failed"),
    };
    assert!(err.to_string().contains("Model not found"), "got: {err}");
}

#[tokio::test]
async fn empty_push_is_noop_and_commit_ok() {
    let (base, captured) = spawn_mock_upstream().await;
    let mut session = stream(&base)
        .start(&RealtimeOptions { model: "m1".into(), language: None })
        .await
        .unwrap();
    session.push_audio(Vec::new()).await.unwrap();
    session.commit().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let slot = captured.lock().unwrap();
    assert_eq!(slot.actions, vec!["run-task"]);
    assert!(slot.binary_frames.is_empty());
}

#[test]
fn sentence_event_mapping() {
    let partial = json!({
        "header": { "event": "result-generated" },
        "payload": { "output": { "sentence": { "text": "你好", "sentence_end": false } } },
    });
    assert_eq!(
        sentence_event(&partial),
        Some(RealtimeEvent::Partial { text: "你好".into() })
    );
    let final_event = json!({
        "header": { "event": "result-generated" },
        "payload": { "output": { "sentence": { "text": "你好。", "sentence_end": true } } },
    });
    assert_eq!(sentence_event(&final_event), Some(RealtimeEvent::Final { text: "你好。".into() }));
    // 句首哨兵帧：空文本的 partial 跳过。
    let sentinel = json!({
        "header": { "event": "result-generated" },
        "payload": { "output": { "sentence": { "text": "", "sentence_end": false } } },
    });
    assert_eq!(sentence_event(&sentinel), None);
    assert_eq!(sentence_event(&json!({"payload": {}})), None);
}

#[test]
fn task_failed_message_prefers_error_message() {
    let failed = json!({
        "header": { "event": "task-failed", "error_code": "Model.NotFound",
                    "error_message": "model not exist" },
    });
    assert_eq!(task_failed_message(&failed), "model not exist");
    let code_only = json!({ "header": { "event": "task-failed", "error_code": "Throttled" } });
    assert_eq!(task_failed_message(&code_only), "Throttled");
    assert_eq!(task_failed_message(&json!({ "header": {} })), "task failed");
}

#[test]
fn endpoint_normalization() {
    assert!(DashStreamRealtime::new("", "k").is_err());
    let stream = DashStreamRealtime::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "k",
    )
    .unwrap();
    assert_eq!(stream.endpoint, "wss://dashscope.aliyuncs.com/api-ws/v1/inference/");
}

/// DashScope 真实连通性冒烟（默认忽略，需要网络与真实密钥）：
/// - `DASHSCOPE_API_KEY`：DashScope 密钥；
/// - `STT_SMOKE_WAV`：16kHz 单声道 PCM16 WAV 冒烟音频（data chunk 裸 PCM 直推）。
/// 运行：`cargo test -p ava-audio dashscope_stream_live_smoke -- --ignored --nocapture`
#[tokio::test]
#[ignore = "requires DASHSCOPE_API_KEY + STT_SMOKE_WAV + network access"]
async fn dashscope_stream_live_smoke() {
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

    let stream = DashStreamRealtime::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        key,
    )
    .unwrap();
    let mut session = stream
        .start(&RealtimeOptions {
            model: "qwen-audio-3.0-asr-flash-streaming".into(),
            language: Some("zh".into()),
        })
        .await
        .expect("start dash stream session");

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
                // 音频推完：VAD 未必自动断句（尾部无静音），以 finish-task 结束输入，
                // 服务端冲刷未闭合句返回终稿（探测脚本验证过的收尾路径）。
                let text = session.finish().await.expect("finish after audio drained");
                println!("final: {text}");
                assert!(!text.trim().is_empty(), "final transcript is empty");
                return;
            }
            None => {}
        }
    }
}
