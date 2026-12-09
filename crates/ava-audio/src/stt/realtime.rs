//! DashScope compatible-mode Realtime ASR 适配器（design §4.2/§12.4，qwen3-asr-flash-realtime）。
//!
//! 会话制协议（OpenAI Realtime 同族）：
//! - 连接：`{ws_base}/realtime?model=<model>`（DashScope 由 [`realtime_ws_base`] 把
//!   compatible-mode 归一为 `api-ws` 网关），头 `Authorization: Bearer <key>` 与
//!   `OpenAI-Beta: realtime=v1`；
//! - 配置：`session.update`（`input_audio_transcription.model` + 可选 `language`，`server_vad` 自动断句）；
//! - 上行：`input_audio_buffer.append`（base64 PCM16 分片）/ `input_audio_buffer.commit`（手动提交）；
//! - 下行：`conversation.item.input_audio_transcription.partial`（增量）→ `.completed`（句终稿）；
//!   `.failed` / `error` → 错误事件。
//!
//! 事件经 `tokio::sync::mpsc` 缓冲：reader task 持上游读半，[`RealtimeSession`] 持写半 +
//! 接收端（`poll_event` 非阻塞取事件、`finish` 阻塞等终稿）。音频字节仅在内存转发，
//! 不落盘、不打日志（design §7）。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::stt::SttError;
use crate::stt::ws_filter::TolerantControlFrames;

/// 底层传输流：明文 TCP 与 TLS（rustls）统一，构造时按 endpoint scheme 选择变体。
pub(crate) type TransportStream = tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>;

/// 上游 WS 流类型：传输层外挂控制帧过滤（DashScope 会发 >125B 违规 ping/close，
/// tungstenite 0.29 硬校验断连；见 [`ws_filter`]）。
pub(crate) type WsStream = WebSocketStream<TolerantControlFrames<TransportStream>>;

/// `finish` 等待终稿的超时。
pub(crate) const FINISH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 实时会话事件：partial 增量 / final 句终稿 / 语音端点 / 上游错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealtimeEvent {
    /// 中间增量文本（草稿态）。
    Partial { text: String },
    /// 一句话的终稿（VAD 断句或手动 commit 后）。
    Final { text: String },
    /// 上游检测到说话开始。
    SpeechStarted,
    /// 上游检测到说话结束。
    SpeechStopped,
    /// 上游错误（transcription failed / 协议 error 事件）。
    Error { message: String },
}

/// 实时会话选项：模型、语言（None = 自动检测）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RealtimeOptions {
    /// 转写模型名（`session.update` 的 `input_audio_transcription.model`）。
    pub model: String,
    /// BCP-47 语言码（如 "zh"）；None 自动检测。
    pub language: Option<String>,
}

/// 实时转写会话：推送 PCM 分片、收取事件、结束等终稿。
pub trait RealtimeSession: Send {
    /// 推送 16kHz 单声道 PCM16 分片（约 100ms/片）。
    fn push_audio(&mut self, pcm: Vec<u8>)
        -> impl std::future::Future<Output = Result<(), SttError>> + Send;
    /// 手动提交当前音频缓冲（`server_vad` 模式下由上游自动断句，无需调用）。
    fn commit(&mut self) -> impl std::future::Future<Output = Result<(), SttError>> + Send;
    /// 结束输入：提交缓冲并阻塞等待终稿文本（超时 10s）。
    fn finish(&mut self) -> impl std::future::Future<Output = Result<String, SttError>> + Send;
    /// 非阻塞收取一个事件（无事件返回 None）。
    fn poll_event(&mut self) -> Option<RealtimeEvent>;
}

/// 实时转写器工厂：建立上游会话。实现方：[`DashRealtime`]。
pub trait RealtimeTranscriber: Send + Sync {
    /// `start` 建立并配置完成的会话句柄。
    type Session: RealtimeSession;
    /// 连接上游 WS、发送 `session.update` 并启动事件解析。
    fn start(
        &self,
        options: &RealtimeOptions,
    ) -> impl std::future::Future<Output = Result<Self::Session, SttError>> + Send;
}

/// DashScope Realtime 转写器。
///
/// `base_url` 指到供应商 REST 网关（如 DashScope compatible-mode
/// `https://dashscope.aliyuncs.com/compatible-mode/v1`），Realtime 端点为
/// `{ws_base}/realtime?model=<model>`；DashScope 的 Realtime WS 与 REST 网关
/// 不同源（`compatible-mode` → `api-ws`），由 [`realtime_ws_base`] 归一。
#[derive(Debug, Clone)]
pub struct DashRealtime {
    endpoint: String,
    api_key: String,
}

impl DashRealtime {
    pub fn new(
        base_url: &str,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<Self, SttError> {
        let ws_base = realtime_ws_base(base_url);
        let endpoint = format!("{ws_base}/realtime?model={}", encode_model(&model.into())?);
        Ok(Self { endpoint, api_key: api_key.into() })
    }
}

impl RealtimeTranscriber for DashRealtime {
    type Session = DashRealtimeSession;

    async fn start(&self, options: &RealtimeOptions) -> Result<Self::Session, SttError> {
        let mut request = self
            .endpoint
            .as_str()
            .into_client_request()
            .map_err(|e| SttError::Network(format!("realtime request build failed: {e}")))?;
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.api_key))
            .map_err(|e| SttError::Upstream(format!("realtime auth header invalid: {e}")))?;
        let headers = request.headers_mut();
        headers.insert("Authorization", auth);
        headers.insert("OpenAI-Beta", HeaderValue::from_static("realtime=v1"));

        // 连接：TCP（wss 再套 TLS）→ 控制帧过滤 → tungstenite 握手/协议层。
        // 拆开 connect_async 是为了在 TLS 与协议层之间插入过滤层。
        let uri = request.uri().clone();
        let scheme = uri.scheme_str().unwrap_or("wss").to_owned();
        let host = uri
            .host()
            .ok_or_else(|| SttError::Network("realtime endpoint has no host".into()))?
            .to_owned();
        let port = uri.port_u16().unwrap_or(if scheme == "wss" { 443 } else { 80 });
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| SttError::Network(format!("realtime tcp connect failed: {e}")))?;
        let transport = if scheme == "wss" {
            let connector = tls_connector()?;
            let server_name = rustls_pki_types::ServerName::try_from(host)
                .map_err(|e| SttError::Network(format!("realtime tls server name invalid: {e}")))?
                .to_owned();
            TransportStream::Rustls(
                connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| SttError::Network(format!("realtime tls handshake failed: {e}")))?,
            )
        } else {
            TransportStream::Plain(tcp)
        };
        let (ws, _response) = client_async(request, TolerantControlFrames::new(transport))
            .await
            .map_err(|e| SttError::Network(format!("realtime connect failed: {e}")))?;
        let (mut write, read) = ws.split();

        // session.update：PCM16 输入 + VAD 自动断句 + 转写模型/语言。
        let mut transcription = json!({ "model": options.model });
        if let Some(language) = options.language.as_deref().filter(|l| !l.is_empty()) {
            transcription["language"] = json!(language);
        }
        let session_update = json!({
            "type": "session.update",
            "session": {
                "input_audio_format": "pcm16",
                "input_audio_transcription": transcription,
                "turn_detection": { "type": "server_vad" },
            },
        });
        let close_reason: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        if let Err(e) = write.send(Message::Text(session_update.to_string().into())).await {
            return Err(write_failure(&close_reason, "session.update", e));
        }

        // reader task：解析上游事件 → mpsc（接收端 drop 后自然退出）。
        // 读错误（含服务端违规帧/强断）必须透传为 Error 事件，不能静默断——
        // 否则上层只能看到连接消失，无法诊断。
        let (tx, rx) = mpsc::channel::<RealtimeEvent>(64);
        let reader_close = Arc::clone(&close_reason);
        tokio::spawn(async move {
            let mut read = read;
            while let Some(msg) = read.next().await {
                match msg {
                    Ok(Message::Text(text)) => {
                        if let Some(event) = parse_upstream_event(&text) {
                            if tx.send(event).await.is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Message::Close(frame)) => {
                        let reason = frame
                            .map(|f| f.reason.to_string())
                            .filter(|r| !r.is_empty())
                            .unwrap_or_else(|| "upstream closed".into());
                        if let Ok(mut slot) = reader_close.lock() {
                            slot.get_or_insert(reason.clone());
                        }
                        let _ = tx.send(RealtimeEvent::Error { message: reason }).await;
                        break;
                    }
                    Err(e) => {
                        let message = format!("realtime read failed: {e}");
                        if let Ok(mut slot) = reader_close.lock() {
                            slot.get_or_insert(message.clone());
                        }
                        let _ = tx
                            .send(RealtimeEvent::Error { message })
                            .await;
                        break;
                    }
                    _ => {}
                }
            }
        });

        Ok(DashRealtimeSession { write, events: rx, close_reason })
    }
}

/// 写半失败的错误映射：上游已关闭（reader 已记录原因）则透传关闭原因，
/// 避免 tungstenite 协议错误（"Sending after closing is not allowed"）掩盖根因。
pub(crate) fn write_failure(
    close_reason: &std::sync::Mutex<Option<String>>,
    op: &str,
    err: impl std::fmt::Display,
) -> SttError {
    close_reason
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .map_or_else(
            || SttError::Network(format!("realtime {op} failed: {err}")),
            SttError::Upstream,
        )
}

/// [`DashRealtime`] 会话句柄：上游写半 + 事件接收端 + 上游关闭原因。
pub struct DashRealtimeSession {
    write: futures_util::stream::SplitSink<WsStream, Message>,
    events: mpsc::Receiver<RealtimeEvent>,
    /// 上游关闭原因（Close 帧或读错误，首个为准）；写半失败时透传它而非协议错误。
    close_reason: Arc<std::sync::Mutex<Option<String>>>,
}

impl DashRealtimeSession {
    /// 写半失败时的错误映射（见 [`write_failure`]）。
    fn send_failure(&self, op: &str, err: impl std::fmt::Display) -> SttError {
        write_failure(&self.close_reason, op, err)
    }
}

impl RealtimeSession for DashRealtimeSession {
    async fn push_audio(&mut self, pcm: Vec<u8>) -> Result<(), SttError> {
        if pcm.is_empty() {
            return Ok(());
        }
        let frame = json!({ "type": "input_audio_buffer.append", "audio": BASE64.encode(&pcm) });
        if let Err(e) = self.write.send(Message::Text(frame.to_string().into())).await {
            return Err(self.send_failure("push audio", e));
        }
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), SttError> {
        if let Err(e) = self
            .write
            .send(Message::Text(
                json!({ "type": "input_audio_buffer.commit" }).to_string().into(),
            ))
            .await
        {
            return Err(self.send_failure("commit", e));
        }
        Ok(())
    }

    async fn finish(&mut self) -> Result<String, SttError> {
        self.commit().await?;
        let wait = async {
            while let Some(event) = self.events.recv().await {
                if let RealtimeEvent::Final { text } = event {
                    return Some(text);
                }
            }
            None
        };
        match tokio::time::timeout(FINISH_TIMEOUT, wait).await {
            Ok(Some(text)) => Ok(text),
            Ok(None) => Err(self.send_failure("finish", "connection closed before final")),
            Err(_) => Err(SttError::Upstream("realtime finish timeout (10s)".into())),
        }
    }

    fn poll_event(&mut self) -> Option<RealtimeEvent> {
        self.events.try_recv().ok()
    }
}

/// 解析上游事件 JSON → [`RealtimeEvent`]（未知事件返回 None，静默忽略）。
fn parse_upstream_event(text: &str) -> Option<RealtimeEvent> {
    let value: Value = serde_json::from_str(text).ok()?;
    match value.get("type")?.as_str()? {
        "conversation.item.input_audio_transcription.completed"
        | "conversation.item.input_audio_transcription.text.done" => {
            Some(RealtimeEvent::Final { text: transcript_of(&value) })
        }
        "conversation.item.input_audio_transcription.partial"
        | "conversation.item.input_audio_transcription.text.delta" => {
            Some(RealtimeEvent::Partial { text: transcript_of(&value) })
        }
        "conversation.item.input_audio_transcription.failed" => Some(RealtimeEvent::Error {
            message: error_message_of(&value, "transcription failed"),
        }),
        "error" => Some(RealtimeEvent::Error {
            message: error_message_of(&value, "upstream error"),
        }),
        "input_audio_buffer.speech_started" => Some(RealtimeEvent::SpeechStarted),
        "input_audio_buffer.speech_stopped" => Some(RealtimeEvent::SpeechStopped),
        _ => None,
    }
}

/// 终稿/增量文本字段（completed/failed 用 `transcript`，delta 用 `delta`）。
fn transcript_of(value: &Value) -> String {
    value
        .get("transcript")
        .or_else(|| value.get("delta"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// 上游错误消息（`error.message` / 顶层 `message`，缺省回退）。
fn error_message_of(value: &Value, fallback: &str) -> String {
    value
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| value.get("message").and_then(Value::as_str))
        .unwrap_or(fallback)
        .to_owned()
}

/// TLS 连接器：显式 ring provider（不依赖进程级 default，测试进程亦可用）+ 系统根证书。
/// 单张坏根证书忽略（尽力加载），整体失败才报错。
pub(crate) fn tls_connector() -> Result<tokio_rustls::TlsConnector, SttError> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| SttError::Network(format!("realtime tls config failed: {e}")))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(config).into())
}

/// `http(s)://` → `ws(s)://`（供应商 base_url 以 https 配置，WS 端点同源转换；去尾斜杠）。
fn http_to_ws(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        trimmed.to_owned()
    }
}

/// Realtime WS 网关归一：DashScope 的 Realtime WS 与 REST 网关不同源
/// （`wss://dashscope.aliyuncs.com/api-ws/v1/realtime`，见官方 Token 鉴权文档），
/// 而 provider base_url 配的是 compatible-mode REST 路径；此处把
/// `/compatible-mode/v1` 归一为 `/api-ws/v1`，其余供应商（OpenAI 兼容 Realtime，
/// `{ws}/realtime` 同源）保持不变。
pub(crate) fn realtime_ws_base(base_url: &str) -> String {
    http_to_ws(base_url).replace("/compatible-mode/v1", "/api-ws/v1")
}

/// model 名 percent-encode（仅允许 unreserved 字符）——URL query 安全；空名报错。
fn encode_model(model: &str) -> Result<String, SttError> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err(SttError::Upstream("realtime model name is empty".into()));
    }
    let mut out = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;
