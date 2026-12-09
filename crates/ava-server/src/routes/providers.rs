//! 供应商行维护端点（P1-d-1：providers 表 = 可维护常量表）。
//!
//! - `GET    /v1/providers`            builtin + custom 行全量下发 + 协议清单；
//! - `POST   /v1/providers`            新增 custom 行（builtin 服务端定 0，重名 409）；
//! - `DELETE /v1/providers/{name}`     仅 custom 行可删（builtin 403；组内有模型 409）；
//! - `PUT    /v1/providers/{name}/key` 组级更新 Key（批量重写组内全部模型键）；
//! - `POST   /v1/models/catalog`       目录发现（**只列不写**，条目带 `added` 标记）。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_providers::discovery::{probe_openai_models, DiscoveryError};
use ava_providers::model_sources::{create_model_source, ModelSyncSource};

use ava_server::middleware::Identity;

use crate::SharedState;
use ava_server::providers::{kind_to_str, ModelStoreError, ProviderRow, SUPPORTED_PROTOCOLS};

/// catalog 探测失败的结构化响应：body `{"code","message"}`，code ∈
/// `invalid_provider` / `auth_failed` / `unreachable` / `protocol_mismatch` /
/// `discovery_unsupported` / `invalid_protocol`（前端按 code 分级文案）。
fn catalog_err(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({ "code": code, "message": message.into() })),
    )
}

/// 错误映射（与 model_records 同款）。
fn store_err(e: ModelStoreError) -> (StatusCode, String) {
    match e {
        ModelStoreError::Conflict(m) => (StatusCode::CONFLICT, m),
        ModelStoreError::NotFound(m) => (StatusCode::NOT_FOUND, m),
        ModelStoreError::Invalid(m) => (StatusCode::BAD_REQUEST, m),
        ModelStoreError::Backend(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

fn row_view(row: &ProviderRow) -> Value {
    json!({
        "name": row.name,
        "display_name": if row.display_name.is_empty() { row.name.clone() } else { row.display_name.clone() },
        "base_url": row.base_url,
        "protocol": row.protocol,
        "builtin": row.builtin,
    })
}

/// `GET /v1/providers`：供应商行全量 + 支持协议清单（前端下拉选项唯一来源）。
pub async fn list_providers(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition().clone();
    let rows = state.models.list_provider_rows(&partition);
    let items: Vec<Value> = rows.iter().map(row_view).collect();
    Json(json!({
        "providers": items,
        "supported_protocols": SUPPORTED_PROTOCOLS,
    }))
}

/// `POST /v1/providers`：新增 custom 行。
pub async fn create_provider_row(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "name is required".into()));
    }
    if name.contains(':') {
        return Err((StatusCode::BAD_REQUEST, "name 不能包含冒号".into()));
    }
    let protocol = body
        .get("protocol")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(p) = &protocol {
        if !SUPPORTED_PROTOCOLS.contains(&p.as_str()) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "protocol {p} 不受支持（可选：{}）",
                    SUPPORTED_PROTOCOLS.join("/")
                ),
            ));
        }
    }
    // builtin 服务端定 0，拒绝伪造。
    let row = ProviderRow {
        name: name.clone(),
        display_name: body
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&name)
            .to_string(),
        base_url: body
            .get("base_url")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        protocol,
        builtin: false,
    };
    let partition = identity.partition().clone();
    state
        .models
        .insert_provider_row(&partition, row)
        .map_err(store_err)?;
    if let Some(key) = body
        .get("api_key")
        .and_then(|v| v.as_str())
        .filter(|k| !k.is_empty())
    {
        state
            .models
            .update_group_api_key(&partition, &name, key)
            .map_err(store_err)?;
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "name": name })),
    ))
}

/// `DELETE /v1/providers/{name}`：仅 custom 行可删；组内有模型 → 409。
pub async fn delete_provider_row(
    State(state): State<SharedState>,
    identity: Identity,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition().clone();
    let rows = state.models.list_provider_rows(&partition);
    let Some(row) = rows.iter().find(|r| r.name == name) else {
        return Err((StatusCode::NOT_FOUND, format!("unknown provider: {name}")));
    };
    if row.builtin {
        return Err((
            StatusCode::FORBIDDEN,
            format!("内置供应商行不可删除: {name}"),
        ));
    }
    let group_models = state
        .models
        .list(&partition)
        .iter()
        .filter(|r| r.provider_name == name)
        .count();
    if group_models > 0 {
        return Err((
            StatusCode::CONFLICT,
            format!("供应商 {name} 组内仍有 {group_models} 个模型，请先删除组内模型"),
        ));
    }
    let removed = state
        .models
        .delete_provider_row(&partition, &name)
        .map_err(store_err)?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("unknown provider: {name}")));
    }
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_in(&partition, &format!("provider:{name}"))
        .ok();
    Ok(Json(json!({ "ok": true, "deleted": name })))
}

/// `PUT /v1/providers/{name}/key`：组级更新 Key（重写组内全部模型键 + 组键）。
pub async fn update_provider_key(
    State(state): State<SharedState>,
    identity: Identity,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let key = body
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if key.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "api_key is required".into()));
    }
    let partition = identity.partition().clone();
    let rows = state.models.list_provider_rows(&partition);
    if !rows.iter().any(|r| r.name == name) {
        return Err((StatusCode::NOT_FOUND, format!("unknown provider: {name}")));
    }
    // A8/D13：square 组键即企业会话令牌（登录收尾写入），禁覆写。
    if name == "square" {
        return Err((
            StatusCode::FORBIDDEN,
            "平台内置模型/供应商由系统管理".to_string(),
        ));
    }
    let updated = state
        .models
        .update_group_api_key(&partition, &name, &key)
        .map_err(store_err)?;
    // 预构建实例烘焙了密钥：组键更新后重建路由索引使新 Key 立即生效。
    super::model_records::rebuild_model_index(&state, identity.partition());
    Ok(Json(json!({ "ok": true, "updated": updated })))
}

/// `POST /v1/models/catalog`：目录发现（**只列不写**；条目带 `added` 标记）。
///
/// body `{provider_name, api_key?, base_url?, protocol?}`：
/// - `provider_name` 对应已存供应商行时缺省值取行默认（Key 取
///   `provider:{name}` 密钥）；行不存在但显式给了 `base_url` 时按**表单
///   当前值**探测（custom 未保存场景，不落盘）。
/// - 分发按生效协议：dashscope → DashScope 原生分页；openai → 已知厂商
///   专用源（端点固定）或按 `base_url` 的 OpenAI 兼容探测；gemini/anthropic
///   返回 `discovery_unsupported`。
/// - 失败按 `catalog_err` 结构化分级；成功但列表为空时顶层 `code = "empty"`
///   （引导手动输入模型 ID 兜底），否则 `code = "ok"`。
pub async fn models_catalog(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let provider_name = body
        .get("provider_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let explicit_base_url = body
        .get("base_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let partition = identity.partition().clone();
    let rows = state.models.list_provider_rows(&partition);
    let row = rows.iter().find(|r| r.name == provider_name);
    if row.is_none() && explicit_base_url.is_none() {
        return Err(catalog_err(
            StatusCode::BAD_REQUEST,
            "invalid_provider",
            format!("unknown provider_name: {provider_name}"),
        ));
    }
    let protocol = body
        .get("protocol")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| row.and_then(|r| r.protocol.clone()))
        .unwrap_or_else(|| "openai".into());
    let mut api_key = body
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if api_key.is_empty() {
        api_key = state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&partition, &format!("provider:{provider_name}"))
            .unwrap_or_default();
    }

    // 既有集合（added 标记依据；catalog 不落库）。
    let existing: std::collections::HashSet<String> = state
        .models
        .list(&partition)
        .into_iter()
        .filter(|r| r.provider_name == provider_name)
        .map(|r| r.model_id)
        .collect();

    let source = ModelSyncSource {
        id: provider_name.clone(),
        api_key: api_key.clone(),
    };
    let entries: Vec<ava_providers::ModelEntry> = match protocol.as_str() {
        // 已知厂商专用源（DashScope 原生分页 / Moonshot / MiniMax / DeepSeek / 智谱 / OpenAI）；
        // 端点固定，必须携带组 Key。
        "dashscope" | "openai" if create_model_source(&source).is_some() => {
            if api_key.is_empty() {
                return Err(catalog_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_provider",
                    format!("请先为供应商「{provider_name}」配置 API Key，再执行目录发现。"),
                ));
            }
            let mlp = create_model_source(&source).ok_or_else(|| {
                catalog_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "invalid_provider",
                    "模型源构造失败",
                )
            })?;
            mlp.list_models().await
        }
        // OpenAI 兼容（custom 行 / 未知厂商 / 表单当前值）：按 base_url 探测，
        // 网络失败结构化分级；无 Key 允许（本地免鉴权网关，如 Ollama）。
        "openai" => {
            let base_url = explicit_base_url
                .or_else(|| row.map(|r| r.base_url.clone()).filter(|s| !s.is_empty()))
                .ok_or_else(|| {
                    catalog_err(
                        StatusCode::BAD_REQUEST,
                        "invalid_provider",
                        "base_url is required",
                    )
                })?;
            let key = (!api_key.is_empty()).then_some(api_key.as_str());
            match probe_openai_models(&base_url, key).await {
                Ok(models) => models
                    .into_iter()
                    .map(|(id, _kind, caps)| {
                        // kind/caps 已由 parse_remote_model_entry 推断，entry_from_input 从 caps 派生 kind。
                        ava_server::providers::entry_from_input(
                            &provider_name,
                            id,
                            None,
                            Some(caps),
                        )
                    })
                    .collect(),
                Err(e) => {
                    return Err(match e {
                        DiscoveryError::AuthFailed => {
                            catalog_err(StatusCode::UNAUTHORIZED, "auth_failed", e.to_string())
                        }
                        DiscoveryError::Unreachable(_) => {
                            catalog_err(StatusCode::BAD_GATEWAY, "unreachable", e.to_string())
                        }
                        DiscoveryError::ProtocolMismatch(_) => catalog_err(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "protocol_mismatch",
                            e.to_string(),
                        ),
                    })
                }
            }
        }
        "gemini" | "anthropic" => {
            return Err(catalog_err(
                StatusCode::NOT_IMPLEMENTED,
                "discovery_unsupported",
                format!("协议 {protocol} 暂不支持自动发现，可手动输入模型 ID"),
            ));
        }
        other => {
            return Err(catalog_err(
                StatusCode::BAD_REQUEST,
                "invalid_protocol",
                format!(
                    "未知协议: {other}（可选：{}）",
                    SUPPORTED_PROTOCOLS.join("/")
                ),
            ));
        }
    };

    // 归一化条目（不落库；added = 该 {provider}:{model_id} 是否已在 models 表）。
    let items: Vec<Value> = entries
        .iter()
        .map(|e| {
            let caps = e.to_capabilities();
            let added = existing.contains(&e.model_id);
            json!({
                "model_id": e.model_id,
                "display_name": e.name,
                // kind 统一 snake_case（与 models 表 kind_to_str 同口径）；
                // 此前用 Debug 格式（"videogeneration"）导致前端 KIND_SET 归一失败、
                // 批量导入落库后全部回退派生为 chat。
                "kind": kind_to_str(e.kind),
                "capabilities": serde_json::to_value(&caps).unwrap_or_default(),
                "context_window_input": caps.context_window_input,
                "context_window_output": caps.context_window_output,
                "prices": e.prices,
                "added": added,
            })
        })
        .collect();
    let (code, message) = if items.is_empty() {
        (
            "empty",
            "该端点未返回任何模型，可检查 Key 权限或手动输入模型 ID",
        )
    } else {
        ("ok", "")
    };
    Ok(Json(json!({
        "code": code,
        "message": message,
        "provider_name": provider_name,
        "protocol": protocol,
        "models": items,
    })))
}
