//! 客户端设置端点（权限与安全 / 开发环境 / 遥测 分节读写）。
//!
//! `telemetry` 分节的 `authorization` 字段特殊路由：值写入 `secrets.json`
//! （键 `telemetry:otlp`），不落 `app-settings.json`；GET 时以
//! `has_authorization` 布尔回告前端，值本身永不出服务端。

use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::Value;

use ava_harness::transcript::UserPartition;

use crate::SharedState;
use ava_server::middleware::Identity;
use ava_server::secrets::{SecretStore, TELEMETRY_AUTH_KEY};

/// 前端回传的「保持既有认证值」哨兵。
const AUTH_MASKED: &str = "__masked__";

/// 读取 telemetry 认证值是否已配置（按请求方分区）。
fn has_telemetry_auth(data_dir: &Path, partition: &UserPartition) -> bool {
    SecretStore::new(data_dir)
        .ok()
        .is_some_and(|s| s.contains_in(partition, TELEMETRY_AUTH_KEY))
}

/// GET /v1/settings：读取全部设置分节。
pub async fn get_app_settings(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition();
    let mut all = state.app_settings.all_in(partition);
    if let Some(Value::Object(map)) = all.get_mut("telemetry") {
        map.insert(
            "has_authorization".into(),
            Value::Bool(has_telemetry_auth(&state.data_dir, partition)),
        );
    }
    Json(all)
}

/// PUT /v1/settings：更新指定分节。
///
/// body 形如 `{ "section": "permission"|"devenv"|"telemetry", "patch": {...} }`。
pub async fn put_app_settings(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition();
    let section = body
        .get("section")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing string 'section'".into()))?;
    let patch = body
        .get("patch")
        .ok_or((StatusCode::BAD_REQUEST, "missing object 'patch'".into()))?;

    // telemetry 分节：authorization 字段改道密钥存储，其余键走常规分节 patch。
    if section == "telemetry" {
        let mut patch = patch.clone();
        let auth = patch
            .get("authorization")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Value::Object(ref mut map) = patch {
            map.remove("authorization");
        }
        if let Some(auth) = auth {
            let mut store = SecretStore::new(&state.data_dir).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("secret store: {e}"),
                )
            })?;
            if auth != AUTH_MASKED {
                // 空串表示清除；非空表示写入新认证值。
                let result = if auth.is_empty() {
                    store.remove_in(partition, TELEMETRY_AUTH_KEY)
                } else {
                    store.set_in(partition, TELEMETRY_AUTH_KEY, &auth)
                };
                result.map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("secret store: {e}"),
                    )
                })?;
            }
        }
        let mut updated = state
            .app_settings
            .update_section_in(partition, section, &patch)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        if let Value::Object(map) = &mut updated {
            map.insert(
                "has_authorization".into(),
                Value::Bool(has_telemetry_auth(&state.data_dir, partition)),
            );
        }
        // 保存成功后热应用遥测配置（免重启）：复用启动期装配逻辑重读落盘配置
        // （含密钥库中的认证值与 env 显式覆盖）。失败仅告警，不影响保存响应。
        // 注：遥测仍是实例级（公共根）配置，热应用读公共根，见报告的耦合提示。
        let cfg = ava_telemetry::Config::from_env_and_file(
            ava_server::app_settings::telemetry_config(&state.data_dir),
        );
        if let Err(e) = ava_telemetry::apply_config(&cfg) {
            tracing::warn!(error = %e, "telemetry 热更新失败；设置已保存，重启后生效");
        }
        return Ok(Json(updated));
    }

    let updated = state
        .app_settings
        .update_section_in(partition, section, patch)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    // 注：browser.enabled 开关仅门禁 Agent 工具调用（browser_control_tools），
    // ava-daemon 生命周期与开关解耦——无条件随 ava-server 启动/按需重拉。

    Ok(Json(updated))
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
