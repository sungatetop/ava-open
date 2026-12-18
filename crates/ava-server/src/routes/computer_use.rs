//! Computer Use 设置端点（开关读写 + 每应用授权管理）。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::middleware::Identity;

use crate::SharedState;

/// GET /v1/computer-use/settings：读取开关状态（enabled / system_input_enabled /
/// preview_enabled，ADR-015 D9）。
pub async fn get_settings(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition();
    Json(json!({
        "enabled": state.computer_use.enabled_in(partition),
        "system_input_enabled": state.computer_use.system_input_enabled_in(partition),
        "preview_enabled": state.computer_use.preview_enabled_in(partition),
    }))
}

/// PUT /v1/computer-use/settings：写入开关状态（三字段均可选，至少提供一个）。
///
/// `preview_enabled` 置 false 时联动关闭全部进行中的预览订阅（`disabled` 终态，
/// ADR-015 D9）；置 true 时不主动恢复——订阅由下一次窗口定向操作重新开启。
pub async fn put_settings(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let enabled = body.get("enabled").map(|value| {
        value.as_bool().ok_or((
            StatusCode::BAD_REQUEST,
            "'enabled' must be a boolean".to_string(),
        ))
    });
    let system_input_enabled = body.get("system_input_enabled").map(|value| {
        value.as_bool().ok_or((
            StatusCode::BAD_REQUEST,
            "'system_input_enabled' must be a boolean".to_string(),
        ))
    });
    let preview_enabled = body.get("preview_enabled").map(|value| {
        value.as_bool().ok_or((
            StatusCode::BAD_REQUEST,
            "'preview_enabled' must be a boolean".to_string(),
        ))
    });
    let (enabled, system_input_enabled, preview_enabled) = match (
        enabled,
        system_input_enabled,
        preview_enabled,
    ) {
        (None, None, None) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "expected boolean 'enabled' and/or 'system_input_enabled' and/or 'preview_enabled'"
                    .into(),
            ))
        }
        (enabled, system_input_enabled, preview_enabled) => (
            enabled.transpose()?,
            system_input_enabled.transpose()?,
            preview_enabled.transpose()?,
        ),
    };
    let partition = identity.partition();
    if let Some(enabled) = enabled {
        state
            .computer_use
            .set_enabled_in(partition, enabled)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    if let Some(system_input_enabled) = system_input_enabled {
        state
            .computer_use
            .set_system_input_enabled_in(partition, system_input_enabled)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    if let Some(preview_enabled) = preview_enabled {
        state
            .computer_use
            .set_preview_enabled_in(partition, preview_enabled)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        if !preview_enabled {
            state.cua_preview.stop_all("disabled");
        }
    }
    Ok(Json(json!({
        "enabled": state.computer_use.enabled_in(partition),
        "system_input_enabled": state.computer_use.system_input_enabled_in(partition),
        "preview_enabled": state.computer_use.preview_enabled_in(partition),
    })))
}

/// GET /v1/computer-use/permissions：查询当前进程的 macOS 桌面权限（ADR-008 D10）。
///
/// 只读检测，不触发系统授权弹窗；非 macOS 平台两项均为 true。
pub async fn get_permissions() -> Json<Value> {
    let permissions = ava_computer::desktop_permissions();
    Json(json!({
        "accessibility": permissions.accessibility,
        "screenRecording": permissions.screen_recording,
    }))
}

/// GET /v1/computer-use/consents：列出当前分区的每应用授权记录。
pub async fn list_consents(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition();
    let apps: Vec<Value> = state
        .cua_consents
        .list_in(partition)
        .into_iter()
        .map(|(app_key, entry)| {
            json!({
                "app_key": app_key,
                "decision": entry.decision,
                "scope": entry.scope,
                "app_id": entry.app_id,
                "exe_path": entry.exe_path,
                "updated_at": entry.updated_at,
            })
        })
        .collect();
    Json(json!({ "apps": apps }))
}

/// DELETE /v1/computer-use/consents/{app_key}：撤销单个应用的授权。
///
/// `app_key` 是规范化 exe 路径（小写、`/` 分隔），路径段须由客户端
/// percent-encode（`encodeURIComponent`），服务端解码后按原值匹配。
pub async fn delete_consent(
    State(state): State<SharedState>,
    identity: Identity,
    Path(app_key): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let app_key = app_key.trim();
    if app_key.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "path parameter 'app_key' is required".to_string(),
        ));
    }
    let partition = identity.partition();
    state
        .cua_consents
        .remove_in(partition, app_key)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// DELETE /v1/computer-use/consents：清空当前分区的全部授权。
pub async fn clear_consents(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition();
    state
        .cua_consents
        .clear_in(partition)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/computer-use/previews/{window_key}/retry：失败态重试（ADR-015 D8）。
///
/// 按登记的 app_id/window_title 重新定位窗口并重建订阅；定位失败仅记日志，
/// 失败态卡片保留（可再次重试）。
pub async fn preview_retry(
    State(state): State<SharedState>,
    Path(window_key): Path<String>,
) -> Json<Value> {
    state.cua_preview.retry(&window_key);
    Json(json!({ "ok": true }))
}

/// DELETE /v1/computer-use/previews/{window_key}：用户关闭预览窗（dismiss）。
pub async fn preview_dismiss(
    State(state): State<SharedState>,
    Path(window_key): Path<String>,
) -> Json<Value> {
    state.cua_preview.dismiss(&window_key);
    Json(json!({ "ok": true }))
}

/// POST /v1/computer-use/previews/{window_key}/pin：钉住/取消钉住预览订阅。
///
/// 钉住期间豁免空闲超时、回合结束倒计时与 LRU 驱逐（悬浮窗「固定」按钮）；
/// body `{ "pinned": bool }`，订阅不存在时为无操作。
pub async fn preview_pin(
    State(state): State<SharedState>,
    Path(window_key): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let pinned = body
        .get("pinned")
        .and_then(Value::as_bool)
        .ok_or((StatusCode::BAD_REQUEST, "'pinned' must be a boolean".to_string()))?;
    state.cua_preview.set_pinned(&window_key, pinned);
    Ok(Json(json!({ "ok": true })))
}
