//! `dash_chat` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::Value;

use super::*;

/// Mock 上游：捕获请求，按预置状态码与响应体回复。
#[derive(Default)]
struct Captured {
    authorization: Option<String>,
    body: Value,
}

struct MockServer {
    captured: Arc<Mutex<Captured>>,
    base_url: String,
}

async fn spawn_mock(status: StatusCode, reply: &'static str) -> MockServer {
    let captured = Arc::new(Mutex::new(Captured::default()));
    let app = axum::Router::new()
        .route(
            "/compatible-mode/v1/chat/completions",
            axum::routing::post(
                move |State(captured): State<Arc<Mutex<Captured>>>,
                      headers: axum::http::HeaderMap,
                      body: Bytes| async move {
                    let mut slot = captured.lock().expect("capture lock");
                    slot.authorization = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    slot.body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    drop(slot);
                    (status, reply).into_response()
                },
            ),
        )
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("mock addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock");
    });
    MockServer {
        captured,
        base_url: format!("http://{addr}/compatible-mode/v1"),
    }
}

fn transcriber(server: &MockServer) -> DashChat {
    DashChat::new(&server.base_url, "test-key", "qwen3-asr-flash").expect("dash chat")
}

fn captured(server: &MockServer) -> Captured {
    server.captured.lock().expect("capture lock").clone_shallow()
}

impl Captured {
    fn clone_shallow(&self) -> Self {
        Self {
            authorization: self.authorization.clone(),
            body: self.body.clone(),
        }
    }
}

/// user content 块里不得出现任何 text 块（design §12.2 实测红线）。
fn assert_no_text_block(content: &Value) {
    let blocks = content.as_array().expect("content array");
    assert!(
        blocks.iter().all(|b| b["type"] != "text"),
        "text block must be absent: {content}"
    );
}

#[tokio::test]
async fn transcribe_builds_data_uri_request_and_parses_content() {
    let server = spawn_mock(
        StatusCode::OK,
        r#"{"choices":[{"message":{"content":" 你好，今天下午开会。 "}}]}"#,
    )
    .await;
    let text = transcriber(&server)
        .transcribe(
            &TranscribeAudio { wav_bytes: b"RIFF....fake wav".to_vec() },
            &TranscribeOptions {
                language: Some("zh".to_owned()),
                prompt: Some("项目评审".to_owned()),
            },
        )
        .await
        .expect("transcribe");

    assert_eq!(text, "你好，今天下午开会。");
    let captured = captured(&server);
    assert_eq!(captured.authorization.as_deref(), Some("Bearer test-key"));
    assert_eq!(captured.body["model"], "qwen3-asr-flash");
    let messages = captured.body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2, "system + user, got: {messages:?}");
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "项目评审");
    assert_eq!(messages[1]["role"], "user");
    let content = &messages[1]["content"];
    assert_no_text_block(content);
    let data = content[0]["input_audio"]["data"].as_str().expect("data");
    assert!(
        data.starts_with("data:audio/wav;base64,"),
        "data uri required: {data}"
    );
    assert_eq!(captured.body["asr_options"]["language"], "zh");
}

#[tokio::test]
async fn transcribe_omits_system_and_asr_options_when_absent() {
    let server = spawn_mock(StatusCode::OK, r#"{"choices":[{"message":{"content":"ok"}}]}"#).await;
    transcriber(&server)
        .transcribe(
            &TranscribeAudio { wav_bytes: b"RIFF".to_vec() },
            &TranscribeOptions { language: None, prompt: None },
        )
        .await
        .expect("transcribe");

    let captured = captured(&server);
    let messages = captured.body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1, "user only, got: {messages:?}");
    assert_eq!(messages[0]["role"], "user");
    assert!(captured.body.get("asr_options").is_none());
}

#[tokio::test]
async fn transcribe_truncates_hotwords_to_400_chars() {
    let server = spawn_mock(StatusCode::OK, r#"{"choices":[{"message":{"content":"ok"}}]}"#).await;
    let hotwords = "热".repeat(500);
    transcriber(&server)
        .transcribe(
            &TranscribeAudio { wav_bytes: b"RIFF".to_vec() },
            &TranscribeOptions { language: None, prompt: Some(hotwords) },
        )
        .await
        .expect("transcribe");

    let captured = captured(&server);
    let system = captured.body["messages"][0]["content"].as_str().expect("system");
    assert_eq!(system.chars().count(), SYSTEM_MESSAGE_MAX_CHARS);
}

#[tokio::test]
async fn transcribe_maps_auth_and_upstream_errors() {
    let server = spawn_mock(StatusCode::UNAUTHORIZED, r#"{"error":"invalid key"}"#).await;
    let result = transcriber(&server)
        .transcribe(
            &TranscribeAudio { wav_bytes: b"RIFF".to_vec() },
            &TranscribeOptions::default(),
        )
        .await;
    assert!(matches!(result, Err(SttError::Auth(_))), "got {result:?}");

    let server = spawn_mock(
        StatusCode::BAD_REQUEST,
        r#"{"error":"The dedicated task 'asr' does not support this input"}"#,
    )
    .await;
    let result = transcriber(&server)
        .transcribe(
            &TranscribeAudio { wav_bytes: b"RIFF".to_vec() },
            &TranscribeOptions::default(),
        )
        .await;
    match result {
        Err(SttError::Upstream(message)) => {
            assert!(message.contains("400"), "got {message}");
            assert!(message.contains("asr"), "got {message}");
        }
        other => panic!("expected Upstream error, got {other:?}"),
    }
}
