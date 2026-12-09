//! DashScope 原生 inference 协议实时适配器（qwen-audio-3.0-asr-flash-streaming，design §12.5）。
//!
//! 与 [`crate::stt::realtime`] 的 OpenAI 风格 `/realtime` 协议不同族：text 帧承载控制指令，
//! 音频走裸 binary 帧（实测 + 官方文档验证）：
//! - 连接：`{ws_base}/inference/`（DashScope 由 [`realtime_ws_base`] 归一为 api-ws 网关），
//!   头 `Authorization: Bearer <key>`（无 `OpenAI-Beta`）；
//! - run-task（`header.streaming` 固定 `"duplex"`，`"out"` 会被服务端**静默忽略音频**）→
//!   `task-started` 后方可上行；
//! - 上行：单声道 PCM16 裸 binary 帧；`continue-task` 仅用于更新上下文，不承载音频；
//! - 下行：`result-generated`（`payload.output.sentence`，`sentence_end=false` → 增量，
//!   `true` → 句终稿）→ finish-task 后收尾稿 → `task-finished`；`task-failed` → 错误。
//!
//! 语言经 run-task `parameters.language_hints` 透传；VAD 断句由服务端完成，无手动提交
//! （`commit` 为空操作）。多句场景下每句各产生一个 Final 事件；[`RealtimeSession::finish`]
//! 返回 finish-task 之后的下一个 Final（服务端会在 finish-task 时冲刷未闭合句）。

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use uuid::Uuid;

use crate::stt::SttError;
use crate::stt::realtime::{
    FINISH_TIMEOUT, RealtimeEvent, RealtimeOptions, RealtimeSession, RealtimeTranscriber,
    WsStream, realtime_ws_base, tls_connector, write_failure,
};
use crate::stt::ws_filter::TolerantControlFrames;

/// `start` 等待 task-started 的超时。
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// DashScope 原生 inference 协议转写器。
///
/// `base_url` 指到供应商 REST 网关（DashScope compatible-mode），端点为
/// `{ws_base}/inference/`；模型名不进 URL，经 run-task payload 传入。
#[derive(Debug, Clone)]
pub struct DashStreamRealtime {
    endpoint: String,
    api_key: String,
}

impl DashStreamRealtime {
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, SttError> {
        if base_url.trim().is_empty() {
            return Err(SttError::Upstream("dash stream base_url is empty".into()));
        }
        let endpoint = format!("{}/inference/", realtime_ws_base(base_url));
        Ok(Self { endpoint, api_key: api_key.into() })
    }
}

impl RealtimeTranscriber for DashStreamRealtime {
    type Session = DashStreamSession;

    async fn start(&self, options: &RealtimeOptions) -> Result<Self::Session, SttError> {
        if options.model.trim().is_empty() {
            return Err(SttError::Upstream("dash stream model name is empty".into()));
        }
        let mut request = self
            .endpoint
            .as_str()
            .into_client_request()
            .map_err(|e| SttError::Network(format!("dash stream request build failed: {e}")))?;
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.api_key))
            .map_err(|e| SttError::Upstream(format!("dash stream auth header invalid: {e}")))?;
        request.headers_mut().insert("Authorization", auth);

        // 连接：TCP（wss 再套 TLS）→ 控制帧过滤 → tungstenite 握手/协议层（同 realtime.rs）。
        let uri = request.uri().clone();
        let scheme = uri.scheme_str().unwrap_or("wss").to_owned();
        let host = uri
            .host()
            .ok_or_else(|| SttError::Network("dash stream endpoint has no host".into()))?
            .to_owned();
        let port = uri.port_u16().unwrap_or(if scheme == "wss" { 443 } else { 80 });
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| SttError::Network(format!("dash stream tcp connect failed: {e}")))?;
        let transport = if scheme == "wss" {
            let connector = tls_connector()?;
            let server_name = rustls_pki_types::ServerName::try_from(host)
                .map_err(|e| SttError::Network(format!("dash stream tls server name invalid: {e}")))?
                .to_owned();
            tokio_tungstenite::MaybeTlsStream::Rustls(
                connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| SttError::Network(format!("dash stream tls handshake failed: {e}")))?,
            )
        } else {
            tokio_tungstenite::MaybeTlsStream::Plain(tcp)
        };
        let (ws, _response) = client_async(request, TolerantControlFrames::new(transport))
            .await
            .map_err(|e| SttError::Network(format!("dash stream connect failed: {e}")))?;
        let (mut write, read) = ws.split();

        // run-task：语言透传 language_hints（None = 自动检测）。
        let mut parameters = json!({ "format": "pcm", "sample_rate": 16000 });
        if let Some(language) = options.language.as_deref().filter(|l| !l.is_empty()) {
            parameters["language_hints"] = json!([language]);
        }
        let task_id = Uuid::new_v4().to_string();
        let run_task = json!({
            "header": { "action": "run-task", "task_id": task_id, "streaming": "duplex" },
            "payload": {
                "task_group": "audio",
                "task": "asr",
                "function": "recognition",
                "model": options.model,
                "parameters": parameters,
                "input": {},
            },
        });
        let close_reason: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        if let Err(e) = write.send(Message::Text(run_task.to_string().into())).await {
            return Err(write_failure(&close_reason, "run-task", e));
        }

        // reader task：task-started 经 oneshot 放行 start；result-generated → 事件流。
        let (tx, rx) = mpsc::channel::<RealtimeEvent>(64);
        let (started_tx, started_rx) = oneshot::channel::<Result<(), String>>();
        let reader_close = Arc::clone(&close_reason);
        tokio::spawn(async move {
            let mut read = read;
            let mut started_tx = Some(started_tx);
            while let Some(msg) = read.next().await {
                match msg {
                    Ok(Message::Text(text)) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                        match value["header"]["event"].as_str().unwrap_or("") {
                            "task-started" => {
                                if let Some(slot) = started_tx.take() {
                                    let _ = slot.send(Ok(()));
                                }
                            }
                            "task-failed" => {
                                let message = task_failed_message(&value);
                                if let Ok(mut slot) = reader_close.lock() {
                                    slot.get_or_insert(message.clone());
                                }
                                if let Some(slot) = started_tx.take() {
                                    let _ = slot.send(Err(message.clone()));
                                }
                                if tx.send(RealtimeEvent::Error { message }).await.is_err() {
                                    break;
                                }
                            }
                            "result-generated" => {
                                if let Some(event) = sentence_event(&value) {
                                    if tx.send(event).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            _ => {}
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
                        let message = format!("dash stream read failed: {e}");
                        if let Ok(mut slot) = reader_close.lock() {
                            slot.get_or_insert(message.clone());
                        }
                        let _ = tx.send(RealtimeEvent::Error { message }).await;
                        break;
                    }
                    _ => {}
                }
            }
        });

        match tokio::time::timeout(START_TIMEOUT, started_rx).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(message))) => return Err(SttError::Upstream(message)),
            Ok(Err(_)) => return Err(closed_or(&close_reason, "upstream closed before task-started")),
            Err(_) => return Err(closed_or(&close_reason, "dash stream task-started timeout (10s)")),
        }
        Ok(DashStreamSession { write, events: rx, close_reason, task_id })
    }
}

/// 上游已关闭/超时时的错误：优先透传 reader 记录的原因。
fn closed_or(close_reason: &std::sync::Mutex<Option<String>>, fallback: &str) -> SttError {
    close_reason.lock().ok().and_then(|slot| slot.clone()).map_or_else(
        || SttError::Upstream(fallback.to_owned()),
        SttError::Upstream,
    )
}

/// `result-generated` → 事件：`sentence_end=true` → Final，否则非空文本 → Partial
/// （句首哨兵帧 text 为空，跳过）。
fn sentence_event(value: &Value) -> Option<RealtimeEvent> {
    let sentence = &value["payload"]["output"]["sentence"];
    let text = sentence["text"].as_str()?.to_owned();
    if sentence["sentence_end"].as_bool()? {
        return Some(RealtimeEvent::Final { text });
    }
    (!text.is_empty()).then_some(RealtimeEvent::Partial { text })
}

/// `task-failed` 错误消息：`header.error_message`，回退 `error_code` / 固定文案。
fn task_failed_message(value: &Value) -> String {
    let header = &value["header"];
    header["error_message"]
        .as_str()
        .or_else(|| header["error_code"].as_str())
        .unwrap_or("task failed")
        .to_owned()
}

/// [`DashStreamRealtime`] 会话句柄：上游写半 + 事件接收端 + 上游关闭原因。
pub struct DashStreamSession {
    write: futures_util::stream::SplitSink<WsStream, Message>,
    events: mpsc::Receiver<RealtimeEvent>,
    /// 上游关闭原因（Close 帧或读错误，首个为准）；写半失败时透传它而非协议错误。
    close_reason: Arc<std::sync::Mutex<Option<String>>>,
    /// run-task 时生成的任务 id（finish-task 复用）。
    task_id: String,
}

impl DashStreamSession {
    /// 写半失败时的错误映射（见 [`write_failure`]）。
    fn send_failure(&self, op: &str, err: impl std::fmt::Display) -> SttError {
        write_failure(&self.close_reason, op, err)
    }
}

impl RealtimeSession for DashStreamSession {
    async fn push_audio(&mut self, pcm: Vec<u8>) -> Result<(), SttError> {
        if pcm.is_empty() {
            return Ok(());
        }
        if let Err(e) = self.write.send(Message::Binary(pcm.into())).await {
            return Err(self.send_failure("push audio", e));
        }
        Ok(())
    }

    /// 协议无手动提交：VAD 自动断句，finish-task 结束输入。
    async fn commit(&mut self) -> Result<(), SttError> {
        Ok(())
    }

    async fn finish(&mut self) -> Result<String, SttError> {
        let frame = json!({
            "header": { "action": "finish-task", "task_id": self.task_id, "streaming": "duplex" },
            "payload": { "input": {} },
        });
        if let Err(e) = self.write.send(Message::Text(frame.to_string().into())).await {
            return Err(self.send_failure("finish", e));
        }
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
            Err(_) => Err(SttError::Upstream("dash stream finish timeout (10s)".into())),
        }
    }

    fn poll_event(&mut self) -> Option<RealtimeEvent> {
        self.events.try_recv().ok()
    }
}

#[cfg(test)]
#[path = "dash_stream_tests.rs"]
mod tests;
