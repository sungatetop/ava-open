//! TTS（语音合成）HTTP 端点（设计 docs/ava-audio/design/ava-tts-design.md §3.3）。
//!
//! `POST /v1/tts/synthesize`（整段合成，WAV 原始字节直返）+
//! `GET /v1/tts/audio`（读取 speak 产物，仅限缓存目录内）。
//! 配置读写复用 `/v1/settings` 的 `tts` 分节，不单独暴露设置端点。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde_json::Value;

use ava_audio::tts::TtsError;
use ava_server::middleware::Identity;

use crate::SharedState;

/// POST /v1/tts/synthesize：整段合成。body `{text, voice?, speed?}` →
/// WAV 字节（Content-Type: audio/wav）；该分区未启用 → 400。
pub async fn synthesize_tts(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let obj = body.as_object().ok_or((
        StatusCode::BAD_REQUEST,
        "body must be a JSON object".to_string(),
    ))?;
    let Some(text) = obj.get("text").and_then(Value::as_str) else {
        return Err((StatusCode::BAD_REQUEST, "text is required".to_string()));
    };
    let voice = obj.get("voice").and_then(Value::as_str);
    let speed = obj.get("speed").and_then(Value::as_f64).map(|s| s as f32);
    if !state.tts.enabled_in(identity.partition()) {
        return Err((
            StatusCode::BAD_REQUEST,
            "TTS 未启用（设置 → 语音合成）".to_string(),
        ));
    }
    let audio = state
        .tts
        .synthesize_in(identity.partition(), text, voice, speed)
        .await
        .map_err(tts_error_response)?;
    Ok(([(header::CONTENT_TYPE, "audio/wav")], audio.wav_bytes))
}

/// GET /v1/tts/audio?path=...：读取 speak 工具落盘的 WAV 产物（聊天内播放）。
/// 路径仅限当前分区的 `<partition>/audio/tts` 缓存目录内（防逃逸），越界/缺失 → 404。
pub async fn get_tts_audio(
    State(state): State<SharedState>,
    identity: Identity,
    Query(params): Query<HashMap<String, String>>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Some(path) = params
        .get("path")
        .map(String::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return Err((StatusCode::BAD_REQUEST, "path is required".to_string()));
    };
    let bytes = state
        .tts
        .read_audio_in(identity.partition(), path)
        .ok_or((StatusCode::NOT_FOUND, "音频不存在或不可访问".to_string()))?;
    Ok(([(header::CONTENT_TYPE, "audio/wav")], bytes))
}

/// [`TtsError`] → HTTP 状态码映射：输入无效 / 鉴权失败（密钥缺失或被拒）→ 400
///（引导设置页修正）；上游音频无效 / 网络 / 协议错误 → 502；本地 IO → 500。
fn tts_error_response(e: TtsError) -> (StatusCode, String) {
    let code = match &e {
        TtsError::InvalidInput(_) | TtsError::Auth(_) => StatusCode::BAD_REQUEST,
        TtsError::InvalidAudio(_) | TtsError::Network(_) | TtsError::Upstream(_) => {
            StatusCode::BAD_GATEWAY
        }
        TtsError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (code, e.to_string())
}
