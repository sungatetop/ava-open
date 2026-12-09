//! STT（语音输入）HTTP 端点（design docs/ava-audio/design/ava-stt-design.md §5.2）。
//!
//! 设置读写、本地模型管理（目录/下载/取消/删除）与整段转写。
//! 音频字节全程不落盘、不写日志（仅错误文案）；`/v1/stt/transcribe` 的
//! 8MB body 上限在 `main.rs` 路由装配处以 `DefaultBodyLimit` 挂载。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_audio::stt::model_store::ModelStatus;
use ava_audio::stt::{catalog, SttError};
use ava_harness::transcript::UserPartition;

use ava_server::middleware::Identity;

use crate::SharedState;

/// GET /v1/stt/settings：读取完整设置。
pub async fn get_stt_settings(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let settings = state.stt.settings().get_in(identity.partition());
    Json(serde_json::to_value(settings).unwrap_or_else(|_| json!({})))
}

/// PUT /v1/stt/settings：patch 语义更新（仅覆盖出现的键），返回更新后的完整设置。
pub async fn put_stt_settings(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let updated = state
        .stt
        .settings()
        .update_in(identity.partition(), &body)
        .map_err(stt_settings_error)?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

/// GET /v1/stt/models：内置模型目录 + 各模型安装状态（含下载进度与最近失败原因）。
pub async fn list_stt_models(State(state): State<SharedState>) -> Json<Value> {
    let entries: Vec<Value> = catalog::CATALOG
        .iter()
        .map(|entry| {
            let status = state
                .stt
                .models()
                .status(entry.id)
                .unwrap_or(ModelStatus::NotInstalled);
            let files: Vec<Value> = entry
                .files
                .iter()
                .map(
                    |file| json!({ "file": file.file, "bytes": file.bytes, "sha256": file.sha256 }),
                )
                .collect();
            json!({
                "id": entry.id,
                "kind": "sense_voice",
                "files": files,
                "languages": match entry.languages {
                    ava_audio::stt::catalog::ModelLanguages::Multilingual => "multilingual",
                    ava_audio::stt::catalog::ModelLanguages::English => "english",
                },
                "description": entry.description,
                "status": status_json(&status),
                "last_error": state.stt.models().last_error(entry.id),
            })
        })
        .collect();
    Json(json!({ "models": entries }))
}

/// POST /v1/stt/models/{id}/download：启动后台下载（源自动降级）；重复请求 409。
pub async fn download_stt_model(
    State(state): State<SharedState>,
    Path(model_id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let models = std::sync::Arc::clone(&state.stt.models_for_download());
    // 幂等：已验证模型直接跳过；并发重复下载经 CAS 拒绝（AlreadyDownloading → 409）。
    match models.status(&model_id) {
        Ok(ModelStatus::Installed { verified: true }) => {
            return Ok(Json(json!({ "status": "installed" })));
        }
        Ok(_) => {}
        Err(e) => return Err(stt_error_response(e)),
    }
    let id = model_id.clone();
    // 新任务启动：清除上一次失败原因（终态以本次为准）。
    models.clear_last_error(&model_id);
    // 重新下载可能覆盖模型文件：先失效 warm 本地实例，避免转写引用旧文件。
    state.stt.invalidate_warm_local(&model_id);
    tokio::spawn(async move {
        if let Err(e) = models.download(&id, |_| {}).await {
            // 失败下载不覆盖已验证模型；原因记录到 last_error，终态经 status() 查询。
            tracing::warn!(model = %id, error = %e, "stt model download failed");
            models.set_last_error(&id, e.to_string());
        }
    });
    Ok(Json(
        json!({ "status": "downloading", "model_id": model_id }),
    ))
}

/// POST /v1/stt/models/{id}/cancel：取消在途下载（幂等）。
pub async fn cancel_stt_download(
    State(state): State<SharedState>,
    Path(model_id): Path<String>,
) -> Json<Value> {
    state.stt.models().cancel(&model_id);
    Json(json!({ "cancelled": true, "model_id": model_id }))
}

/// DELETE /v1/stt/models/{id}：删除本地模型（含取消在途下载）。
pub async fn delete_stt_model(
    State(state): State<SharedState>,
    Path(model_id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state
        .stt
        .models()
        .delete(&model_id)
        .await
        .map_err(stt_error_response)?;
    // 模型文件已删除：失效 warm 本地实例，避免转写引用不存在的文件。
    state.stt.invalidate_warm_local(&model_id);
    Ok(Json(json!({ "deleted": true, "model_id": model_id })))
}

/// POST /v1/stt/transcribe：整段转写。body = WAV 原始字节（Content-Type: audio/wav，
/// ≤8MB），query `?language=` 覆盖设置语言（auto 视为自动检测）。
pub async fn transcribe_stt(
    State(state): State<SharedState>,
    identity: Identity,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, error_json("empty audio body")));
    }
    let language = query.get("language").map(String::as_str);
    let text = state
        .stt
        .transcribe_in(identity.partition(), body.to_vec(), language)
        .await
        .map_err(stt_error_response)?;
    Ok(Json(json!({ "text": text })))
}

// ---------------------------------------------------------------------------
// 实时转写 WS 桥（design §5.2）
// ---------------------------------------------------------------------------

/// GET /v1/stt/realtime：前端 ⇄ ava-server ⇄ 供应商实时转写 WS 桥。
///
/// 上行：二进制帧 = 16kHz PCM16 分片（OpenAI realtime 直传 `input_audio_buffer.append`，
/// DashScope 原生 inference 直传 binary 帧）；文本帧控制消息 `{type:"commit"}`（手动提交
/// 缓冲）/ `{type:"stop"}`（结束并等终稿）。
/// 下行（前端简化协议）：`{type:"partial"|"final"|"error"|"speech_started"|"speech_stopped", ...}`。
/// 密钥不出边车：上游连接由 service 依 realtime 配置 + secrets 按供应商分派适配器。
async fn handle_realtime_bridge(
    mut socket: axum::extract::ws::WebSocket,
    state: SharedState,
    partition: Arc<UserPartition>,
) {
    use ava_audio::stt::realtime::RealtimeSession;

    // 建立上游会话：service 层按供应商解析协议并分派适配器（stt.rs `realtime_start`）。
    // 配置缺失/未启用/连接失败 → 下发 error 后关闭。
    let mut session = match state.stt.realtime_start_in(&partition).await {
        Ok(session) => session,
        Err(e) => {
            tracing::warn!(error = %e, "stt realtime bridge: upstream session rejected");
            let _ = socket
                .send(axum::extract::ws::Message::Text(
                    json!({ "type": "error", "message": e.to_string() })
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    // 双向转发：前端分片/控制消息 ↔ 上游事件（20ms 轮询 poll_event，本地转发可接受）。
    let mut events = tokio::time::interval(std::time::Duration::from_millis(20));
    events.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    axum::extract::ws::Message::Binary(pcm) => {
                        if RealtimeSession::push_audio(&mut session, pcm.to_vec())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    axum::extract::ws::Message::Text(text) => {
                        let control: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        match control["type"].as_str() {
                            Some("commit") => {
                                if RealtimeSession::commit(&mut session)
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Some("stop") => {
                                let payload = match RealtimeSession::finish(&mut session).await {
                                    Ok(text) => json!({ "type": "final", "text": text }),
                                    Err(e) => json!({ "type": "error", "message": e.to_string() }),
                                };
                                let _ = socket
                                    .send(axum::extract::ws::Message::Text(
                                        payload.to_string().into(),
                                    ))
                                    .await;
                                break;
                            }
                            _ => {}
                        }
                    }
                    axum::extract::ws::Message::Close(_) => break,
                    _ => {}
                }
            }
            _ = events.tick() => {
                let mut downstream_closed = false;
                while let Some(event) = RealtimeSession::poll_event(&mut session) {
                    let payload = match event {
                        ava_audio::stt::realtime::RealtimeEvent::Partial { text } => {
                            json!({ "type": "partial", "text": text })
                        }
                        ava_audio::stt::realtime::RealtimeEvent::Final { text } => {
                            json!({ "type": "final", "text": text })
                        }
                        ava_audio::stt::realtime::RealtimeEvent::Error { message } => {
                            json!({ "type": "error", "message": message })
                        }
                        ava_audio::stt::realtime::RealtimeEvent::SpeechStarted => {
                            json!({ "type": "speech_started" })
                        }
                        ava_audio::stt::realtime::RealtimeEvent::SpeechStopped => {
                            json!({ "type": "speech_stopped" })
                        }
                    };
                    if socket
                        .send(axum::extract::ws::Message::Text(payload.to_string().into()))
                        .await
                        .is_err()
                    {
                        downstream_closed = true;
                        break;
                    }
                }
                if downstream_closed {
                    break;
                }
            }
        }
    }
    tracing::info!("stt realtime bridge: session closed");
}

/// GET /v1/stt/realtime 路由 handler：升级 WS 并进入桥接循环。
pub async fn realtime_stt(
    State(state): State<SharedState>,
    identity: Identity,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    let partition = Arc::clone(identity.partition());
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"])
        .on_upgrade(move |socket| handle_realtime_bridge(socket, state, partition))
}

/// 模型状态 → 端点 JSON 形态。
fn status_json(status: &ModelStatus) -> Value {
    match status {
        ModelStatus::NotInstalled => json!({ "state": "not_installed" }),
        ModelStatus::Downloading {
            downloaded_bytes,
            total_bytes,
        } => json!({
            "state": "downloading",
            "downloaded_bytes": downloaded_bytes,
            "total_bytes": total_bytes,
        }),
        ModelStatus::Installed { verified } => {
            json!({ "state": "installed", "verified": verified })
        }
    }
}

/// 设置校验错误 → 400 JSON 响应。
fn stt_settings_error(e: String) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, error_json(&e))
}

/// [`SttError`] → HTTP 状态码映射：
/// - 音频无效 / 模型未就绪 / 供应商配置或密钥缺失 → 400（引导设置页修正）；
/// - 未知模型 → 404；下载中重复请求 → 409；
/// - 上游网络 / 协议错误透传 502；本地 IO → 500。
///
/// 错误原因以 JSON `{"error": ...}` 返回：前端据状态码给出兜底文案的同时，
/// 可从 body 提取业务原因展示（如 "供应商未配置 API Key"），避免只报 "400"。
fn stt_error_response(e: SttError) -> (StatusCode, Json<Value>) {
    let code = match &e {
        SttError::InvalidAudio(_) | SttError::ModelNotReady(_) | SttError::Auth(_) => {
            StatusCode::BAD_REQUEST
        }
        SttError::UnknownModel(_) => StatusCode::NOT_FOUND,
        SttError::AlreadyDownloading(_) | SttError::Cancelled => StatusCode::CONFLICT,
        SttError::Network(_) | SttError::Upstream(_) => StatusCode::BAD_GATEWAY,
        SttError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (code, error_json(&e.to_string()))
}

/// 错误原因 → JSON body（对齐前端 `safeDetailFromBody` 的提取契约）。
fn error_json(message: &str) -> Json<Value> {
    Json(json!({ "error": message }))
}

#[cfg(test)]
#[path = "stt_tests.rs"]
mod tests;
