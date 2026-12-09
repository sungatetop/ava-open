//! DashScope CosyVoice WebSocket 双向流适配器（design §3.1 P2；协议镜像 [`crate::stt::dash_stream`]）。
//!
//! 与 ASR inference 协议同族：text 帧承载控制指令与文本输入，音频走裸 binary 帧
//! （dashscope SDK `tts_v2.SpeechSynthesizer` 语义）：
//! - 连接：`{ws_base}/inference/`（DashScope 由 [`crate::stt::realtime::realtime_ws_base`]
//!   归一为 api-ws 网关），头 `Authorization: Bearer <key>`；
//! - run-task（`task_group: "audio"` / `task: "tts"` / `function: "SpeechSynthesizer"`，
//!   `streaming: "duplex"`）→ `task-started` 后方可上行；
//! - 上行：`continue-task` 承载增量文本（`payload.input.text`），`finish-task` 结束输入
//!   （duplex 下必须显式 finish，否则音频流尽后服务端等待后续输入直至任务超时，实测 23 s）；
//! - 下行：binary 帧 = 音频块（`format: "pcm"`，裸 PCM16LE）；text 帧 `result-generated`
//!   （`payload.output.sentence.type`：`sentence-begin` / `sentence-synthesis`（随 binary
//!   音频块）/ `sentence-end`）为句级进度事件（可忽略），`task-finished` → 收尾，
//!   `task-failed` → 错误。
//!
//! 实测（2026-10-12，cosyvoice-v3-flash）：连接+task-started 229 ms，首包 306 ms
//!（SSE 线 488–538 ms），17 字 → 4.0 s 音频；见 docs/ava-audio/design/ava-tts-design.md §4。
//!
//! 音频参数固定 24 kHz / 单声道 / 16 bit，与 HTTP SSE 线（[`crate::tts::dash_sse`]）一致。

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

use crate::stt::realtime::{realtime_ws_base, tls_connector, WsStream};
use crate::stt::ws_filter::TolerantControlFrames;
use crate::stt::SttError;
use crate::tts::engine::{SynthesizedAudio, TtsEngine};
use crate::tts::{SynthOptions, TtsError, wav};

/// `start` 等待 task-started 的超时（对齐 [`crate::stt::dash_stream`]）。
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 音频输出采样率（Hz）；CosyVoice WS 线与 SSE 线一致取 24 kHz。
const SAMPLE_RATE: u32 = 24000;

/// DashScope CosyVoice WS 双向流 TTS 适配器。
///
/// `base_url` 指到供应商 REST 网关（DashScope compatible-mode），端点为
/// `{ws_base}/inference/`；模型名经 run-task payload 传入（不进 URL）。
#[derive(Debug, Clone)]
pub struct DashWsCloudTts {
    endpoint: String,
    api_key: String,
    model: String,
}

impl DashWsCloudTts {
    pub fn new(
        base_url: &str,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<Self, TtsError> {
        let model = model.into();
        if base_url.trim().is_empty() {
            return Err(TtsError::Network("dash ws tts base_url is empty".into()));
        }
        if model.trim().is_empty() {
            return Err(TtsError::InvalidInput("dash ws tts model name is empty".into()));
        }
        Ok(Self {
            endpoint: format!("{}/inference/", realtime_ws_base(base_url)),
            api_key: api_key.into(),
            model,
        })
    }

    /// 发起一次流式合成会话：连接 + run-task，阻塞至 `task-started`。
    pub async fn start(&self, opts: &SynthOptions) -> Result<TtsStreamSession, TtsError> {
        let mut request = self
            .endpoint
            .as_str()
            .into_client_request()
            .map_err(|e| TtsError::Network(format!("dash ws tts request build failed: {e}")))?;
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.api_key))
            .map_err(|e| TtsError::Network(format!("dash ws tts auth header invalid: {e}")))?;
        request.headers_mut().insert("Authorization", auth);

        // 连接：TCP（wss 再套 TLS）→ 控制帧过滤 → tungstenite 握手（镜像 stt::dash_stream）。
        let uri = request.uri().clone();
        let scheme = uri.scheme_str().unwrap_or("wss").to_owned();
        let host = uri
            .host()
            .ok_or_else(|| TtsError::Network("dash ws tts endpoint has no host".into()))?
            .to_owned();
        let port = uri.port_u16().unwrap_or(if scheme == "wss" { 443 } else { 80 });
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| TtsError::Network(format!("dash ws tts tcp connect failed: {e}")))?;
        let transport = if scheme == "wss" {
            let connector = tls_connector().map_err(stt_to_tts)?;
            let server_name = rustls_pki_types::ServerName::try_from(host)
                .map_err(|e| TtsError::Network(format!("dash ws tls server name invalid: {e}")))?
                .to_owned();
            tokio_tungstenite::MaybeTlsStream::Rustls(
                connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| TtsError::Network(format!("dash ws tts tls handshake failed: {e}")))?,
            )
        } else {
            tokio_tungstenite::MaybeTlsStream::Plain(tcp)
        };
        let (ws, _response) = client_async(request, TolerantControlFrames::new(transport))
            .await
            .map_err(|e| TtsError::Network(format!("dash ws tts connect failed: {e}")))?;
        let (mut write, read) = ws.split();

        let task_id = Uuid::new_v4().to_string();
        let run_task = tts_run_task_frame(&task_id, &self.model, opts);
        let close_reason: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        if let Err(e) = write.send(Message::Text(run_task.to_string().into())).await {
            return Err(tts_write_failure(&close_reason, "run-task", e));
        }

        // reader task：binary 帧 → Audio 事件；task-finished → 收尾；task-failed → 错误。
        let (tx, rx) = mpsc::channel::<TtsStreamEvent>(64);
        let (started_tx, started_rx) = oneshot::channel::<Result<(), String>>();
        let reader_close = Arc::clone(&close_reason);
        tokio::spawn(async move {
            let mut read = read;
            let mut started_tx = Some(started_tx);
            while let Some(msg) = read.next().await {
                match msg {
                    Ok(Message::Binary(bytes)) => {
                        if tx.send(TtsStreamEvent::Audio(bytes.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Ok(Message::Text(text)) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                        match value["header"]["event"].as_str().unwrap_or("") {
                            "task-started" => {
                                if let Some(slot) = started_tx.take() {
                                    let _ = slot.send(Ok(()));
                                }
                            }
                            "task-finished" => {
                                let _ = tx.send(TtsStreamEvent::Finished).await;
                                break;
                            }
                            "task-failed" => {
                                let message = task_failed_message(&value);
                                if let Ok(mut slot) = reader_close.lock() {
                                    slot.get_or_insert(message.clone());
                                }
                                let _ = tx.send(TtsStreamEvent::Error(message)).await;
                                break;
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
                        let _ = tx.send(TtsStreamEvent::Error(reason)).await;
                        break;
                    }
                    Err(e) => {
                        let message = format!("dash ws tts read failed: {e}");
                        if let Ok(mut slot) = reader_close.lock() {
                            slot.get_or_insert(message.clone());
                        }
                        let _ = tx.send(TtsStreamEvent::Error(message)).await;
                        break;
                    }
                    _ => {}
                }
            }
        });

        match tokio::time::timeout(START_TIMEOUT, started_rx).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(message))) => return Err(TtsError::Upstream(message)),
            Ok(Err(_)) => {
                return Err(closed_or(&close_reason, "upstream closed before task-started"));
            }
            Err(_) => {
                return Err(closed_or(&close_reason, "dash ws tts task-started timeout (10s)"));
            }
        }
        Ok(TtsStreamSession { write, audio: rx, close_reason, task_id, finished: false })
    }
}

impl TtsEngine for DashWsCloudTts {
    /// 整段合成（WS 单任务）：全文一次上行 → 收尽音频块 → 包 WAV 头。
    async fn synthesize(
        &self,
        text: &str,
        opts: &SynthOptions,
    ) -> Result<SynthesizedAudio, TtsError> {
        let mut session = self.start(opts).await?;
        session.push_text(text).await?;
        session.collect_wav().await
    }
}

/// [`SttError`]（stt 层公共设施）→ [`TtsError`]。
fn stt_to_tts(e: SttError) -> TtsError {
    TtsError::Network(e.to_string())
}

/// 上游已关闭/超时时的错误：优先透传 reader 记录的原因。
fn closed_or(close_reason: &std::sync::Mutex<Option<String>>, fallback: &str) -> TtsError {
    close_reason.lock().ok().and_then(|slot| slot.clone()).map_or_else(
        || TtsError::Upstream(fallback.to_owned()),
        TtsError::Upstream,
    )
}

/// 写半失败时的错误映射（镜像 [`write_failure`]，映射到 [`TtsError`]）。
fn tts_write_failure(
    close_reason: &std::sync::Mutex<Option<String>>,
    op: &str,
    err: impl std::fmt::Display,
) -> TtsError {
    close_reason.lock().ok().and_then(|slot| slot.clone()).map_or_else(
        || TtsError::Network(format!("dash ws tts {op} failed: {err}")),
        TtsError::Upstream,
    )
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

/// run-task 帧：TTS 任务组 + 音色/语速参数（format=pcm，24 kHz 单声道）。
/// 参数组对齐 dashscope SDK `tts_v2.SpeechSynthesizer`（text_type/volume/pitch 缺失
/// 时服务端会等待输入直至任务超时）。
fn tts_run_task_frame(task_id: &str, model: &str, opts: &SynthOptions) -> Value {
    json!({
        "header": { "action": "run-task", "task_id": task_id, "streaming": "duplex" },
        "payload": {
            "task_group": "audio",
            "task": "tts",
            "function": "SpeechSynthesizer",
            "model": model,
            "parameters": {
                "text_type": "PlainText",
                "voice": opts.voice,
                "format": "pcm",
                "sample_rate": SAMPLE_RATE,
                "volume": 50,
                "rate": opts.speed,
                "pitch": 1.0,
            },
            "input": {},
        },
    })
}

/// continue-task 帧：增量文本（空文本由调用方拦截）。
fn tts_continue_task_frame(task_id: &str, text: &str) -> Value {
    json!({
        "header": { "action": "continue-task", "task_id": task_id, "streaming": "duplex" },
        "payload": { "input": { "text": text } },
    })
}

/// finish-task 帧：结束文本输入，等待音频流尽与 `task-finished`。
fn tts_finish_task_frame(task_id: &str) -> Value {
    json!({
        "header": { "action": "finish-task", "task_id": task_id, "streaming": "duplex" },
        "payload": { "input": {} },
    })
}

/// 流式合成会话事件：音频块（裸 PCM16LE）/ 上游错误 / 任务完成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsStreamEvent {
    /// 音频块（`format: "pcm"`，裸 PCM16LE；24 kHz 单声道）。
    Audio(Vec<u8>),
    /// 上游错误（task-failed / 连接关闭 / 读失败）。
    Error(String),
    /// 任务完成（task-finished；此前的 Audio 事件已全部入队）。
    Finished,
}

/// [`DashWsCloudTts`] 流式会话句柄：上游写半 + 音频事件接收端 + 上游关闭原因。
///
/// 文本可多次 [`TtsStreamSession::push_text`] 增量上行（LLM 分句喂入），随后
/// [`TtsStreamSession::finish`] 结束输入；音频块经 [`TtsStreamSession::next_event`]
/// 持续流出（边合成边播放语义），或 [`TtsStreamSession::collect_wav`] 收尽打包。
pub struct TtsStreamSession {
    write: futures_util::stream::SplitSink<WsStream, Message>,
    audio: mpsc::Receiver<TtsStreamEvent>,
    /// 上游关闭原因（Close 帧或读错误，首个为准）；写半失败时透传它而非协议错误。
    close_reason: Arc<std::sync::Mutex<Option<String>>>,
    /// run-task 时生成的任务 id（continue-task / finish-task 复用）。
    task_id: String,
    /// finish-task 已发出（幂等防重）。
    finished: bool,
}

impl TtsStreamSession {
    /// 增量上行文本（continue-task）；空文本为 no-op。
    pub async fn push_text(&mut self, text: &str) -> Result<(), TtsError> {
        if text.is_empty() {
            return Ok(());
        }
        let frame = tts_continue_task_frame(&self.task_id, text);
        if let Err(e) = self.write.send(Message::Text(frame.to_string().into())).await {
            return Err(tts_write_failure(&self.close_reason, "push text", e));
        }
        Ok(())
    }

    /// 结束文本输入（finish-task，幂等）；音频继续经 [`TtsStreamSession::next_event`] 流出。
    pub async fn finish(&mut self) -> Result<(), TtsError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let frame = tts_finish_task_frame(&self.task_id);
        if let Err(e) = self.write.send(Message::Text(frame.to_string().into())).await {
            return Err(tts_write_failure(&self.close_reason, "finish", e));
        }
        Ok(())
    }

    /// 阻塞收下一个流事件；`None` = 连接已关闭且事件排空。
    pub async fn next_event(&mut self) -> Option<TtsStreamEvent> {
        self.audio.recv().await
    }

    /// 收尽音频块并打包 WAV（内部先 finish-task；无音频块报上游错误）。
    pub async fn collect_wav(mut self) -> Result<SynthesizedAudio, TtsError> {
        self.finish().await?;
        let mut pcm: Vec<u8> = Vec::new();
        while let Some(event) = self.audio.recv().await {
            match event {
                TtsStreamEvent::Audio(chunk) => pcm.extend_from_slice(&chunk),
                TtsStreamEvent::Error(message) => return Err(TtsError::Upstream(message)),
                TtsStreamEvent::Finished => break,
            }
        }
        if pcm.is_empty() {
            return Err(TtsError::Upstream("no audio data in dash ws tts stream".into()));
        }
        // 丢弃奇数尾字节（半样本不会出现，防御性处理）。
        if !pcm.len().is_multiple_of(2) {
            pcm.pop();
        }
        let samples: Vec<i16> =
            pcm.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
        Ok(SynthesizedAudio { wav_bytes: wav::encode_pcm16(&samples, SAMPLE_RATE, 1), sample_rate: SAMPLE_RATE })
    }
}

#[cfg(test)]
#[path = "dash_ws_tests.rs"]
mod tests;
