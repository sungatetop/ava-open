//! 传输层瞬时重试集成测试：本地 mock HTTP server 验证 429 退避重试。
//!
//! 覆盖三个场景：
//! 1. 非流式请求 429 两次后成功 → 重试后返回正常响应；
//! 2. 持续 429 → 重试耗尽（默认策略 1 + 3 次）后返回最后一次 Provider 错误；
//! 3. 流式请求 429 一次后成功 → 重连后正常产出 SSE 事件。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ava_providers::error::ApiError;
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::types::{InputMessage, MessageRequest, StreamEvent};

/// mock server 的响应脚本步骤。
enum Step {
    /// 429 + `Retry-After: 0`（测试加速：重试延迟取 0）。
    RateLimited,
    /// 401 鉴权失败（永久错误，不应重试）。
    Unauthorized,
    /// 200 + JSON 完整响应体。
    OkJson(String),
    /// 200 + SSE 响应体。
    OkSse(String),
}

fn sample_request() -> MessageRequest {
    MessageRequest {
        model: "test-model".to_string(),
        max_tokens: 16,
        messages: vec![InputMessage::user_text("hi")],
        ..Default::default()
    }
}

const SUCCESS_JSON: &str = r#"{"id":"chatcmpl-1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#;

const SUCCESS_SSE: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
    "data: [DONE]\n\n",
);

/// 读取完整 HTTP 请求（头 + Content-Length 体），避免响应早于请求体写入。
fn read_request(stream: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(head_end) = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|pos| pos + 4)
        {
            let head = String::from_utf8_lossy(&buf[..head_end]);
            let content_len = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            if buf.len() >= head_end + content_len {
                return;
            }
        }
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn respond(stream: &mut TcpStream, status_line: &str, extra_headers: &str, body: &str) {
    let response = format!(
        "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// 启动脚本化 mock server，返回 (base_url, 请求计数)。
/// 脚本耗尽后重复最后一个步骤（供"持续失败"场景）。
fn spawn_scripted_server(steps: Vec<Step>) -> (String, Arc<AtomicUsize>) {
    // helper 函数不在 #[test] 作用域内，unwrap/expect 会被 workspace lint 拦截，改用 panic!。
    let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
        panic!("绑定本地端口失败");
    };
    let Ok(addr) = listener.local_addr() else {
        panic!("读取本地端口失败");
    };
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_clone = counter.clone();
    std::thread::spawn(move || {
        let steps = steps;
        for (idx, mut stream) in listener.incoming().flatten().enumerate() {
            read_request(&mut stream);
            counter_clone.fetch_add(1, Ordering::SeqCst);
            let step = match steps.get(idx).or_else(|| steps.last()) {
                Some(step) => step,
                None => panic!("脚本步骤为空"),
            };
            match step {
                Step::RateLimited => respond(
                    &mut stream,
                    "HTTP/1.1 429 Too Many Requests",
                    "Retry-After: 0\r\n",
                    r#"{"error":{"message":"rate limited"}}"#,
                ),
                Step::Unauthorized => respond(
                    &mut stream,
                    "HTTP/1.1 401 Unauthorized",
                    "",
                    r#"{"error":{"message":"invalid api key"}}"#,
                ),
                Step::OkJson(body) => {
                    respond(&mut stream, "HTTP/1.1 200 OK", "", body);
                }
                Step::OkSse(body) => respond(
                    &mut stream,
                    "HTTP/1.1 200 OK",
                    "Content-Type: text/event-stream\r\n",
                    body,
                ),
            }
        }
    });
    (format!("http://{addr}/v1"), counter)
}

fn client(base_url: String) -> OpenAiClient {
    OpenAiClient::new(OpenAiConfig::new(base_url, None))
}

#[tokio::test]
async fn send_message_retries_on_429_then_succeeds() {
    let (base, counter) = spawn_scripted_server(vec![
        Step::RateLimited,
        Step::RateLimited,
        Step::OkJson(SUCCESS_JSON.to_string()),
    ]);
    let response = client(base).send_message(&sample_request(), /*on_retry*/ None).await.unwrap();
    // 1 次原始请求 + 2 次重试。
    assert_eq!(counter.load(Ordering::SeqCst), 3);
    let text = response.content.iter().find_map(|b| match b {
        ava_providers::types::ContentBlock::Text { text } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text.as_deref(), Some("ok"));
}

#[tokio::test]
async fn send_message_returns_error_after_retries_exhausted() {
    let (base, counter) = spawn_scripted_server(vec![Step::RateLimited]);
    let err = client(base).send_message(&sample_request(), /*on_retry*/ None).await.unwrap_err();
    // 默认策略：1 次原始请求 + 3 次重试。
    assert_eq!(counter.load(Ordering::SeqCst), 4);
    match err {
        ApiError::Provider { status: 429, message, .. } => {
            assert_eq!(message, "rate limited");
        }
        other => panic!("期望 429 Provider 错误，实际: {other}"),
    }
}

#[tokio::test]
async fn send_message_does_not_retry_on_permanent_error() {
    let (base, counter) = spawn_scripted_server(vec![Step::Unauthorized]);
    let err = client(base).send_message(&sample_request(), /*on_retry*/ None).await.unwrap_err();
    // 401 为永久错误：仅 1 次请求，不重试。
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    match err {
        ApiError::Provider { status: 401, message, .. } => {
            assert_eq!(message, "invalid api key");
        }
        other => panic!("期望 401 Provider 错误，实际: {other}"),
    }
}

#[tokio::test]
async fn stream_message_retries_on_429_then_streams() {
    let (base, counter) = spawn_scripted_server(vec![
        Step::RateLimited,
        Step::OkSse(SUCCESS_SSE.to_string()),
    ]);
    let mut stream =
        client(base).stream_message(&sample_request(), /*on_retry*/ None).await.unwrap();
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    let mut text = String::new();
    let mut stopped = false;
    while let Some(event) = futures_util::StreamExt::next(&mut stream).await {
        match event.unwrap() {
            StreamEvent::ContentBlockDelta {
                delta: ava_providers::types::ContentBlockDelta::TextDelta { text: t },
                ..
            } => text.push_str(&t),
            StreamEvent::MessageStop => stopped = true,
            _ => {}
        }
    }
    assert_eq!(text, "hi");
    assert!(stopped);
}

#[tokio::test]
async fn retry_listener_receives_notice_per_retry() {
    use ava_providers::transport::RetryNotice;
    use std::sync::Mutex;

    let (base, counter) = spawn_scripted_server(vec![
        Step::RateLimited,
        Step::RateLimited,
        Step::OkJson(SUCCESS_JSON.to_string()),
    ]);
    let notices: Arc<Mutex<Vec<RetryNotice>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = notices.clone();
    let on_retry = move |notice: &RetryNotice| sink.lock().unwrap().push(notice.clone());
    let response = client(base)
        .send_message(&sample_request(), Some(&on_retry))
        .await
        .unwrap();
    assert_eq!(counter.load(Ordering::SeqCst), 3);
    // 每次重试回调一次，携带序号（1 起）/策略上限/短原因。
    let got = notices.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].attempt, 1);
    assert_eq!(got[1].attempt, 2);
    assert_eq!(got[1].max_retries, 3);
    assert_eq!(got[1].reason, "HTTP 429");
    assert_eq!(got[1].delay_ms, 0); // Retry-After: 0 优先于指数退避
    let text = response.content.iter().find_map(|b| match b {
        ava_providers::types::ContentBlock::Text { text } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text.as_deref(), Some("ok"));
}
