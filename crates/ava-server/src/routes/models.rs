//! 模型管理端点（Provider / 模型 / 密钥测试 / 拉取）。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_providers::{create_model_source, ModelSyncSource};
use ava_server::chat_completions::{handle_chat_completion, ChatCompletionRequest};
use ava_server::providers::{kind_to_str, verify_openai_key};

use ava_server::middleware::Identity;

use crate::SharedState;

pub async fn chat_completion(
    State(state): State<SharedState>,
    Json(req): Json<ChatCompletionRequest>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let provider = state
        .router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .resolve_arc_checked(&req.model)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let resp = handle_chat_completion(provider, req)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(serde_json::to_value(resp).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

pub async fn list_models(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition().clone();
    let providers = state
        .providers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let secrets = state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // legacy providers[] 形状（v14 起仅 has_key/name/base_url 仍被前端消费；
    // 模型内容单源于下方 models 表平铺视图）。
    let items: Vec<Value> = providers
        .list(&partition)
        .into_iter()
        .map(|cfg| {
            let has_key = secrets.contains_in(&partition, &format!("provider:{}", cfg.name));
            json!({
                "name": cfg.name,
                "base_url": cfg.base_url,
                "has_key": has_key,
            })
        })
        .collect();
    // 对话默认单源 = model_policy 表（P2-a；v13 迁移已将旧 settings 键播种进策略表）。
    let default_model = state
        .models
        .policy_get(&partition, "conversation")
        .filter(|s| !s.is_empty());
    drop(providers);
    drop(secrets);
    // P1-c：`models` 表平铺视图（单一数据主体；含继承标注与密钥掩码）。
    let rows = state.models.list_provider_rows(&partition);
    let models: Vec<Value> = state
        .models
        .list(&partition)
        .iter()
        .map(|rec| super::model_records::record_view(&state.models, &partition, &rows, rec))
        .collect();
    // 场景策略（P2-d-1：前端目录单请求直读；三键齐全，未配置为 null）。
    let policy_rows = state.models.policy_all(&partition);
    let policy: serde_json::Map<String, Value> = super::model_records::POLICY_SCENES
        .iter()
        .map(|scene| {
            let model = policy_rows
                .iter()
                .find(|(s, _)| s == scene)
                .map(|(_, m)| Value::String(m.clone()))
                .unwrap_or(Value::Null);
            (scene.to_string(), model)
        })
        .collect();
    Json(
        json!({ "providers": items, "models": models, "default_model": default_model, "policy": policy }),
    )
}

/// `POST /v1/models/providers`：已废弃（P1-e-3，410 Gone）。
///
/// 模型以模型为中心管理：新增供应商行用 `POST /v1/providers`，新增模型用
/// `POST /v1/models`。
pub async fn create_provider(
    State(_state): State<SharedState>,
    Json(_body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    Err((
        StatusCode::GONE,
        "该端点已废弃：新增供应商请用 POST /v1/providers，新增模型请用 POST /v1/models".into(),
    ))
}

/// `PATCH /v1/models/providers/{name}`：已废弃（P1-e-3，410 Gone）。
pub async fn update_provider(
    State(_state): State<SharedState>,
    Path(_name): Path<String>,
    Json(_body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    Err((
        StatusCode::GONE,
        "该端点已废弃：请改用 PATCH /v1/models/{id} 更新模型，或 DELETE + POST /v1/providers 重建供应商行".into(),
    ))
}

/// `DELETE /v1/models/providers/{name}`：已废弃（P1-e-3，410 Gone）。
pub async fn delete_provider(
    State(_state): State<SharedState>,
    Path(_name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    Err((
        StatusCode::GONE,
        "该端点已废弃：删除供应商请用 DELETE /v1/providers/{name}".into(),
    ))
}

pub async fn set_default_model(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    // 前端统一传 `provider:model` 格式。
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if model.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "model is required".into()));
    }
    tracing::info!(model = %model, "set_default_model: 收到设置默认模型请求");
    let partition = identity.partition().clone();
    // P2-a：对话默认单源 = model_policy 表 conversation 场景（存在性 + enabled 校验）。
    let rec = state
        .models
        .get(&partition, &model)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("模型不存在: {model}")))?;
    if !rec.enabled {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("模型已停用，不能设为对话默认: {model}"),
        ));
    }
    state
        .models
        .policy_set(&partition, "conversation", &model)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tracing::info!(model = %model, "set_default_model: 已持久化（model_policy.conversation）");
    super::model_records::spawn_butler_activation_after_model_update(&state, identity.uid());
    Ok(Json(json!({ "ok": true, "default_model": model })))
}

pub async fn test_provider(
    State(state): State<SharedState>,
    identity: Identity,
    Path(provider): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let base_url = body
        .get("base_url")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let api_key = body
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    // 优先用请求体密钥，其次用已存储密钥，再其次用 ProviderStore 配置的 base_url。
    let partition = identity.partition().clone();
    let key = if !api_key.is_empty() {
        api_key
    } else {
        state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&partition, &format!("provider:{provider}"))
            .unwrap_or_default()
            .to_string()
    };
    // base_url 缺省时从 ProviderStore 读取。
    let base_url = if base_url.is_empty() {
        state
            .providers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&partition, &provider)
            .map(|c| c.base_url)
            .unwrap_or_default()
    } else {
        base_url
    };
    let model = if model.is_empty() {
        state
            .models
            .list(&partition)
            .into_iter()
            .find(|r| r.provider_name == provider)
            .map(|r| r.model_id)
            .unwrap_or_default()
    } else {
        model
    };
    // 采样参数取该模型记录里保存的配置（部分模型对取值有硬约束：Kimi 3.1 要求
    // temperature=1、火山引擎同类不接受 0 温度）；记录不存在时不下发，走网关默认。
    let sampling = state
        .models
        .list(&partition)
        .into_iter()
        .find(|r| r.provider_name == provider && r.model_id == model)
        .and_then(|r| r.entry.capabilities.and_then(|c| c.sampling));

    let result = verify_openai_key(&base_url, &key, &model, sampling.as_ref()).await;
    // 组级测试结果落状态（P1-4）：组内全部模型行一并写入（新供应商组无模型行 → no-op）。
    state
        .models
        .record_provider_test(&partition, &provider, result.ok);
    Json(serde_json::to_value(result).unwrap_or_default())
}

/// `POST /v1/models/providers/{name}/sync`：统一「刷新目录」入口（P1-5）。
///
/// 已知厂商走 `create_model_source` 原生目录（与创作侧 `sync_models` 同一分发）；
/// 未知/自定义供应商回退 OpenAI 兼容 `/v1/models` 拉取。条目经 `upsert_synced`
/// 落库：只增改不删，本地覆盖（base_url/协议/密钥/启停）不受影响。
/// 返回 `{ ok, provider, added, updated, total }`。
pub async fn sync_provider_models(
    State(state): State<SharedState>,
    identity: Identity,
    Path(provider): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition().clone();
    let api_key = state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_in(&partition, &format!("provider:{provider}"))
        .unwrap_or_default()
        .to_string();
    if api_key.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("请先为供应商「{provider}」配置 API Key，再刷新目录。"),
        ));
    }
    // 已知厂商：原生目录；未知供应商：OpenAI 兼容回退（base_url 取供应商行）。
    let entries: Vec<ava_providers::ModelEntry> = match create_model_source(&ModelSyncSource {
        id: provider.clone(),
        api_key: api_key.clone(),
    }) {
        Some(mlp) => mlp.list_models().await,
        None => {
            let base_url = state
                .providers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&partition, &provider)
                .map(|c| c.base_url)
                .unwrap_or_default();
            if base_url.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "供应商行未配置 base_url，无法拉取目录".into(),
                ));
            }
            let client = ava_providers::openai_compat::OpenAiClient::new(
                ava_providers::openai_compat::OpenAiConfig::new(base_url, Some(api_key)),
            );
            client
                .list_models()
                .await
                .into_iter()
                .map(|(id, kind, mut caps)| {
                    let (static_input, static_output) =
                        ava_providers::capabilities::context_windows_for(&id);
                    if caps.context_window_input.is_none() {
                        caps.context_window_input = Some(static_input);
                    }
                    if caps.context_window_output.is_none() {
                        caps.context_window_output = Some(static_output);
                    }
                    caps.kind = Some(caps.kind.unwrap_or(kind));
                    ava_server::providers::entry_from_input(&provider, id, None, Some(caps))
                })
                .collect()
        }
    };
    if entries.is_empty() {
        return Err((
            StatusCode::BAD_GATEWAY,
            "目录拉取返回空（Key 无效、网络不可达或协议不匹配）".into(),
        ));
    }
    let mut added = 0usize;
    let mut updated = 0usize;
    for entry in &entries {
        match state.models.upsert_synced(&partition, &provider, entry) {
            Ok(true) => added += 1,
            Ok(false) => updated += 1,
            Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        }
    }
    tracing::info!(provider = %provider, added, updated, "sync_provider_models: 目录已刷新");
    Ok(Json(json!({
        "ok": true,
        "provider": provider,
        "added": added,
        "updated": updated,
        "total": entries.len(),
    })))
}

/// 从供应商模型列表拉取：**统一走 `create_model_source`**（与数据库 `sync_models` 同一分发），
/// 因此 DashScope 走原生 `/api/v1/models` 分页、Moonshot/Kimi 走自身实现、
/// OpenAI/兼容走 `/v1/models`。
///
/// 请求体：`{ base_url?, api_key?, provider? }`。
/// - 传 `provider` 时：优先读取 body 中的 `base_url`/`api_key`，否则从 ProviderStore / SecretStore 读取。
/// - 未传 `provider` 时：回退为 OpenAI 兼容 list_models（保留历史用途：自定义 base_url 临时探测）。
pub async fn fetch_models(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Json<Value> {
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut base_url = body
        .get("base_url")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut api_key = body
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    // 传 provider 时：优先 body，其次从持久化读取。
    let partition = identity.partition().clone();
    if !provider.is_empty() {
        if base_url.is_empty() {
            if let Some(cfg) = state
                .providers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&partition, &provider)
            {
                base_url = cfg.base_url;
            }
        }
        if api_key.is_empty() {
            api_key = state
                .secrets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_in(&partition, &format!("provider:{provider}"))
                .unwrap_or_default();
        }
    }

    // 优先走 create_model_source（provider 已知时，分发会选择对应实现，
    // 例如 DashScope → 原生 /api/v1/models 分页 + 全量模型）。
    let entries: Option<Vec<ava_providers::ModelEntry>> = if !provider.is_empty() {
        // 各供应商的 base_url 按供应商固定（见 model_source_base_url），
        // 但用户在 body/store 中填了兼容 base_url 时我们希望仍能走正确端点；
        // create_model_source 会忽略传入 source.base_url，直接用
        // 自身固定端点，因此始终可正确命中 DashScope 原生、Moonshot 原生等。
        let source = ModelSyncSource {
            id: provider.clone(),
            api_key: api_key.clone(),
        };
        match create_model_source(&source) {
            Some(mlp) => {
                // 已知供应商但密钥为空：DashScope / Moonshot / OpenAI 等都要求密钥；
                // 提前给明确提示，不要让各 vendor 自己报 HTTP 401/空列表被前端误解。
                if api_key.is_empty() {
                    return Json(json!({
                        "ok": false,
                        "error": format!("请先为供应商「{provider}」配置 API Key，再执行同步。")
                    }));
                }
                Some(mlp.list_models().await)
            }
            // 未知自定义供应商（如用户手动添加的 OpenAI 兼容端点）：不报错，
            // 回退到下方 OpenAI 兼容 `/v1/models` 拉取（需 base_url + api_key）。
            None => None,
        }
    } else {
        None
    };

    // 工厂未命中（未知 provider，或请求未带 provider 只给 base_url）：
    // 回退 OpenAI 兼容 list_models。
    let items: Vec<Value> = if let Some(entries) = entries {
        entries
            .into_iter()
            .map(|e| {
                let caps = e.capabilities.unwrap_or_default();
                json!({
                    "id": e.model_id,
                    "name": e.name,
                    // kind 统一 snake_case（与 catalog / models 表同口径）。
                    "kind": kind_to_str(e.kind),
                    "description": e.description,
                    "status": e.status,
                    "prices": e.prices.iter().filter_map(|p| serde_json::to_value(p).ok()).collect::<Vec<_>>(),
                    "context_window": e.context_window,
                    "input_tokens": e.input_tokens,
                    "output_tokens": e.output_tokens,
                    "tools": caps.tools,
                    "vision": caps.vision,
                    "pdf": caps.pdf,
                    "parallel_tool_calls": caps.parallel_tool_calls,
                    "streaming": caps.streaming,
                    "context_window_input": caps.context_window_input,
                    "context_window_output": caps.context_window_output,
                    "max_tool_rounds": caps.max_tool_rounds,
                    "reasoning_effort": caps.reasoning_effort,
                    "reasoning_efforts": caps.reasoning_efforts,
                    "sampling": caps.sampling,
                    "family": caps.family,
                    "capabilities": serde_json::to_value(caps).unwrap_or_default(),
                    "input_modalities": e.input_modalities,
                    "output_modalities": e.output_modalities,
                    "task_abilities": e.task_abilities,
                    "tags": e.tags,
                    "raw": e.raw,
                })
            })
            .collect()
    } else {
        if base_url.is_empty() {
            return Json(
                json!({ "ok": false, "error": "base_url is required (or pass an existing provider name)" }),
            );
        }
        let client = ava_providers::openai_compat::OpenAiClient::new(
            ava_providers::openai_compat::OpenAiConfig::new(base_url, {
                if api_key.is_empty() {
                    None
                } else {
                    Some(api_key)
                }
            }),
        );
        let models = client.list_models().await;
        models
            .into_iter()
            .map(|(id, kind, caps)| {
                let (static_input, static_output) =
                    ava_providers::capabilities::context_windows_for(&id);
                let eff_kind = caps.kind.unwrap_or(kind);
                json!({
                    "id": id,
                    "kind": eff_kind,
                    "tools": caps.tools,
                    "vision": caps.vision,
                    "pdf": caps.pdf,
                    "parallel_tool_calls": caps.parallel_tool_calls,
                    "streaming": caps.streaming,
                    "context_window_input": caps.context_window_input.unwrap_or(static_input),
                    "context_window_output": caps.context_window_output.unwrap_or(static_output),
                    "max_tool_rounds": caps.max_tool_rounds,
                    "reasoning_effort": caps.reasoning_effort,
                    "reasoning_efforts": caps.reasoning_efforts,
                    "sampling": caps.sampling,
                    "family": caps.family,
                    // 整体 caps 透传（含探测预填的 reasoning_efforts），前端 syncModels
                    // 全量回传 updateProvider 时零丢失。
                    "capabilities": serde_json::to_value(caps).unwrap_or_default(),
                })
            })
            .collect()
    };
    Json(json!({ "ok": true, "models": items }))
}
