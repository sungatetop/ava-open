//! `transcriptions` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;

use super::*;

/// Mock 上游：捕获请求（Authorization / Content-Type / body），按预置状态码与响应体回复。
#[derive(Default)]
struct Captured {
    authorization: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

struct MockServer {
    captured: Arc<Mutex<Captured>>,
    base_url: String,
}

async fn spawn_mock(status: StatusCode, reply: &'static str) -> MockServer {
    let captured = Arc::new(Mutex::new(Captured::default()));
    let app = axum::Router::new()
        .route(
            "/v1/audio/transcriptions",
            axum::routing::post(
                move |State(captured): State<Arc<Mutex<Captured>>>,
                      headers: HeaderMap,
                      body: Bytes| async move {
                    let mut slot = captured.lock().expect("capture lock");
                    slot.authorization = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    slot.content_type = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    slot.body = body.to_vec();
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
        base_url: format!("http://{addr}/v1"),
    }
}

fn transcriber(server: &MockServer, capabilities: Capabilities) -> Transcriptions {
    Transcriptions::new(&server.base_url, "test-key", "whisper-1")
        .expect("transcriptions")
        .with_capabilities(capabilities)
}

fn request() -> (TranscribeAudio, TranscribeOptions) {
    (
        TranscribeAudio {
            wav_bytes: b"RIFF....fake wav".to_vec(),
        },
        TranscribeOptions {
            language: Some("zh".to_owned()),
            prompt: Some("项目评审".to_owned()),
        },
    )
}

#[tokio::test]
async fn transcribe_sends_multipart_and_parses_text() {
    let server = spawn_mock(StatusCode::OK, r#"{"text": " 你好，世界。 "}"#).await;
    let text = transcriber(&server, Capabilities { language: true, prompt: true })
        .transcribe(&request().0, &request().1)
        .await
        .expect("transcribe");

    assert_eq!(text, "你好，世界。");
    let captured = server.captured.lock().expect("capture lock");
    assert_eq!(captured.authorization.as_deref(), Some("Bearer test-key"));
    let content_type = captured.content_type.as_deref().expect("content-type");
    assert!(content_type.starts_with("multipart/form-data"), "got {content_type}");
    let body = String::from_utf8_lossy(&captured.body);
    assert!(body.contains("name=\"model\""), "body: {body}");
    assert!(body.contains("whisper-1"), "body: {body}");
    assert!(body.contains("name=\"response_format\""), "body: {body}");
    assert!(body.contains("json"), "body: {body}");
    assert!(body.contains("name=\"file\""), "body: {body}");
    assert!(body.contains("filename=\"recording.wav\""), "body: {body}");
    assert!(body.contains("audio/wav"), "body: {body}");
    assert!(body.contains("name=\"language\""), "body: {body}");
    assert!(body.contains("zh"), "body: {body}");
    assert!(body.contains("name=\"prompt\""), "body: {body}");
    assert!(body.contains("项目评审"), "body: {body}");
}

#[tokio::test]
async fn transcribe_omits_optional_fields_without_capability_or_empty_value() {
    let server = spawn_mock(StatusCode::OK, r#"{"text": "hi"}"#).await;
    // 能力位全关（默认）；同时语言/热词传空串，验证双保险过滤。
    let transcriber = transcriber(&server, Capabilities::default());
    let audio = TranscribeAudio { wav_bytes: b"RIFF".to_vec() };
    let options = TranscribeOptions {
        language: Some(String::new()),
        prompt: Some(String::new()),
    };
    transcriber
        .transcribe(&audio, &options)
        .await
        .expect("transcribe");

    let slot = server.captured.lock().expect("capture lock");
    let body = String::from_utf8_lossy(&slot.body);
    assert!(!body.contains("name=\"language\""), "body: {body}");
    assert!(!body.contains("name=\"prompt\""), "body: {body}");
}

#[tokio::test]
async fn transcribe_maps_401_to_auth_error() {
    let server = spawn_mock(StatusCode::UNAUTHORIZED, r#"{"error":"bad key"}"#).await;
    let result = transcriber(&server, Capabilities::default())
        .transcribe(&request().0, &request().1)
        .await;
    assert!(matches!(result, Err(SttError::Auth(_))), "got {result:?}");
}

#[tokio::test]
async fn transcribe_maps_upstream_error_with_response_body() {
    let server = spawn_mock(StatusCode::INTERNAL_SERVER_ERROR, "model overloaded").await;
    let result = transcriber(&server, Capabilities::default())
        .transcribe(&request().0, &request().1)
        .await;
    match result {
        Err(SttError::Upstream(message)) => {
            assert!(message.contains("500"), "got {message}");
            assert!(message.contains("model overloaded"), "got {message}");
        }
        other => panic!("expected Upstream error, got {other:?}"),
    }
}
