//! 创作（Creative）端点。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::chat_completions::{handle_chat_completion, ChatCompletionRequest};

use crate::SharedState;

/// 列出创作供应商（只读；供应商配置/密钥由统一模型引擎管理）。
pub async fn creative_list_providers(State(state): State<SharedState>) -> Json<Value> {
    let providers = state.creative.list_providers();
    Json(json!({ "providers": providers }))
}

/// 同步某供应商的创作模型列表。
pub async fn creative_sync_models(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if provider.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "provider is required".into()));
    }
    let models = state
        .creative
        .sync_models(&provider)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "models": models })))
}

/// 列出某供应商的创作模型（从统一模型引擎存储读取，只读）。
pub async fn creative_list_models(
    State(state): State<SharedState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let provider = params.get("provider").cloned().unwrap_or_default();
    if provider.is_empty() {
        // 未指定供应商：返回空列表（前端先 sync 再展示）。
        return Json(json!({ "models": [] }));
    }
    let models = state.creative.list_models(&provider);
    Json(json!({ "models": models }))
}

/// 提交创作任务。
pub async fn creative_submit_task(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let task_type: ava_creative::CreativeTaskType = serde_json::from_value(
        body.get("task_type")
            .cloned()
            .unwrap_or(json!("text_to_image")),
    )
    .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid task_type: {e}")))?;
    let params: ava_creative::CreativeParams =
        serde_json::from_value(body.get("params").cloned().unwrap_or(json!({})))
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid params: {e}")))?;

    // text_process 为纯文本 LLM 操作：不走第三方生成 provider，改由 ava-server 的
    // ProviderRouter（默认模型）调用 LLM 处理，manager 仅负责创建/更新任务记录。
    if task_type.is_text() {
        return handle_text_process_submit(&state, params).await;
    }

    if provider.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "provider is required".into()));
    }
    let task_id = state
        .creative
        .manager()
        .submit_task(&provider, task_type, params)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "task_id": task_id })))
}

/// 处理 text_process 任务提交：创建任务记录 → LLM 调用 → 更新为 Completed/Failed。
async fn handle_text_process_submit(
    state: &SharedState,
    params: ava_creative::CreativeParams,
) -> Result<Json<Value>, (StatusCode, String)> {
    let text = params
        .text
        .clone()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "params.text is required".into()))?;
    let operation = params
        .operation
        .clone()
        .unwrap_or_else(|| "summarize".into());
    let model = params
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| {
            state
                .router
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .default_model()
                .unwrap_or("")
                .to_string()
        });

    let task_id = uuid::Uuid::new_v4().simple().to_string();
    state
        .creative
        .manager()
        .create_text_process_task(task_id.clone(), &params, &model)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    // 在 spawn 前解析 provider（Arc 可跨任务共享），避免把 state 引用带进异步任务。
    let provider = state
        .router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .resolve_arc(&model)
        .ok_or_else(|| {
            (
                StatusCode::BAD_GATEWAY,
                format!("未找到模型 {model} 对应的 Provider"),
            )
        })?;

    let manager = state.creative.manager();
    let task_id_clone = task_id.clone();
    tokio::spawn(async move {
        let result = run_text_process_llm(provider, &model, &operation, &text).await;
        match result {
            Ok(output) => manager.complete_text_process_task(&task_id_clone, output),
            Err(e) => manager.fail_text_process_task(&task_id_clone, e),
        }
    });

    Ok(Json(json!({ "task_id": task_id })))
}

/// 调用 LLM（ProviderRouter 默认模型）执行文本处理操作，返回处理结果。
async fn run_text_process_llm(
    provider: Arc<dyn ava_providers::Provider>,
    model: &str,
    operation: &str,
    text: &str,
) -> Result<String, String> {
    let op_desc = match operation {
        "translate" => "翻译为中文",
        "rewrite" => "重写",
        "expand" => "扩写",
        "compress" => "压缩",
        "format" => "格式化排版",
        _ => "摘要",
    };
    let system = format!("你是专业的文本处理助手。请对用户提供的文本执行「{op_desc}」操作，直接输出处理后的结果，不要添加任何解释或前后缀。");
    let user = text.to_string();

    let req = ChatCompletionRequest {
        // 剥掉 `provider:` 前缀，请求体使用裸模型名。
        model: model
            .split_once(':')
            .map(|(_, m)| m.to_string())
            .unwrap_or_else(|| model.to_string()),
        messages: vec![
            ava_server::chat_completions::ChatMessage {
                role: "system".into(),
                content: system,
            },
            ava_server::chat_completions::ChatMessage {
                role: "user".into(),
                content: user,
            },
        ],
        temperature: Some(0.4),
        max_tokens: Some(4096),
        stream: false,
    };
    let resp = handle_chat_completion(provider, req)
        .await
        .map_err(|e| format!("LLM 调用失败: {e}"))?;
    resp.choices
        .into_iter()
        .next()
        .map(|c| c.message.content)
        .ok_or_else(|| "LLM 返回空结果".to_string())
}

/// 查询创作任务。
pub async fn creative_get_task(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let task = state
        .creative
        .manager()
        .get_task(&id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("unknown task: {id}")))?;
    Ok(Json(serde_json::to_value(task).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// 列出创作任务。
pub async fn creative_list_tasks(State(state): State<SharedState>) -> Json<Value> {
    let tasks = state.creative.manager().list_tasks();
    Json(json!({ "tasks": tasks }))
}

/// 获取任务类型级默认供应商/模型配置。
pub async fn creative_get_defaults(State(state): State<SharedState>) -> Json<Value> {
    let defaults = state.creative.get_defaults();
    Json(json!({ "defaults": defaults }))
}

/// 保存任务类型级默认供应商/模型配置。
pub async fn creative_save_defaults(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let defaults: ava_creative::CreativeDefaults = serde_json::from_value(body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid defaults: {e}")))?;
    state
        .creative
        .save_defaults(defaults)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// 列出所有已保存的创作画布。
pub async fn creative_list_canvases(State(state): State<SharedState>) -> Json<Value> {
    let canvases = state.creative.list_canvases();
    Json(json!({ "canvases": canvases }))
}

/// 新增或更新创作画布。
pub async fn creative_save_canvas(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing id".to_string()))?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("未命名画布");
    let data = body
        .get("data")
        .ok_or((StatusCode::BAD_REQUEST, "missing data".to_string()))?
        .to_string();
    state
        .creative
        .save_canvas(id, name, &data)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// 删除创作画布。
pub async fn creative_delete_canvas(
    State(state): State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .creative
        .delete_canvas(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}
