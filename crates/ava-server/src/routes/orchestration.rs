//! 智能体编排 HTTP/WS 端点。
//!
//! - `GET/POST /v1/orchestration/sessions`：列表（当前激活工作区）/ 创建。
//! - `GET/PATCH/DELETE /v1/orchestration/sessions/{id}`：详情 / 重命名 / 删除。
//! - `PUT /v1/orchestration/sessions/{id}/graph`：更新编排图（校验后落盘）。
//! - `POST /v1/orchestration/sessions/{id}/run|stop`：运行（跑到目标节点或整图）/ 停止。
//! - `POST/GET /v1/orchestration/sessions/{id}/publish`：发布当前草稿图为不可变版本 / 读取发布信息。
//! - `POST /v1/orchestration/sessions/{id}/invoke`：调用已发布编排（blocking，运行发布快照图）。
//! - `GET /v1/orchestration/published`：当前工作区已发布编排列表（工具发现/调用面板用）。
//! - `GET /v1/orchestration/sessions/{id}/runs`：运行摘要列表（倒序）。
//! - `GET /v1/orchestration/sessions/{id}/runs/{run_id}`：运行详情（终态 + journal）。
//! - `GET /v1/orchestration/sessions/{id}/versions`：版本历史列表（倒序）。
//! - `GET /v1/orchestration/sessions/{id}/versions/{v}`：版本快照（含图，只读）。
//! - `POST /v1/orchestration/sessions/{id}/versions/{v}/rollback`：回滚草图到历史版本。
//! - `POST /v1/orchestration/sessions/{id}/nodes/{node_id}/clear-chat`：清空节点会话。
//! - `GET /v1/orchestration/node-metadata`：全部节点类型的端口元数据（前端权威源）。
//! - `GET /v1/orchestration/sessions/{id}/export`：导出编排 DSL（YAML 文件下载，对齐 Dify App DSL）。
//! - `POST /v1/orchestration/import`：导入 DSL 文本创建新编排（kind/版本/图校验）。
//! - `GET /ws/orchestration/{id}`：编排事件 WS 推送（session/run_state 全量 + node 增量 + graph 进度）。

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};

use ava_server::orchestration::{NodeKind, NodeType, OrchestrationEvent, OrchestrationGraph};

use crate::SharedState;

/// 读取当前激活工作区（编排会话列表按工作区隔离）。
async fn active_ws(state: &SharedState) -> PathBuf {
    state
        .active_workspace()
        .await
        .map(PathBuf::from)
        .unwrap_or_else(|| state.workspace_root.clone())
}

/// GET /v1/orchestration/sessions：列出编排会话摘要。
pub async fn list_orchestration_sessions(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ws = active_ws(&state).await;
    let sessions = state
        .orchestration
        .list(&ws)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::to_value(sessions).unwrap_or(json!([]))))
}

/// POST /v1/orchestration/sessions：创建编排会话（默认 Start/End 骨架图）。
///
/// body 可选：`name`（显示名）、`description`（编排用途描述，供 Agent
/// 发现/调用时判断用途）。
pub async fn create_orchestration_session(
    State(state): State<SharedState>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (name, description) = body
        .map(|Json(v)| {
            (
                v.get("name").and_then(|n| n.as_str()).map(String::from),
                v.get("description")
                    .and_then(|n| n.as_str())
                    .map(String::from),
            )
        })
        .unwrap_or((None, None));
    let ws = active_ws(&state).await;
    let session = state
        .orchestration
        .create(&ws, name, description)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&session).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/orchestration/sessions/{id}/export：导出编排 DSL（YAML 文件下载）。
///
/// 仅导出定义态（name/description/graph）；`Content-Disposition` 带建议文件名
/// （ASCII 兜底 + RFC 5987 UTF-8 编码），前端也可自行以会话名命名保存。
pub async fn export_orchestration_dsl(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    let (filename, yaml) = state
        .orchestration
        .export_dsl(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let ascii: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let disposition = format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        urlencoding::encode(&filename)
    );
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-yaml; charset=utf-8")
        .header(header::CONTENT_DISPOSITION, disposition)
        .body(Body::from(yaml))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// POST /v1/orchestration/import：导入 DSL 文本创建新编排。
///
/// body：`{ content: "<YAML 文本>", name?: "覆盖名" }`；kind/版本过新/图校验
/// 失败一律 400 返回原因。成功返回新会话全量（同 create 端点）。
pub async fn import_orchestration_dsl(
    State(state): State<SharedState>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (content, name) = body
        .map(|Json(v)| {
            (
                v.get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("name")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .filter(|s| !s.trim().is_empty()),
            )
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "缺少 DSL 内容".to_string()));
    }
    let ws = active_ws(&state).await;
    let session = state
        .orchestration
        .import_dsl(&ws, &content, name)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&session).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/orchestration/published：当前工作区已发布编排列表（工具发现/调用面板用）。
pub async fn list_published_orchestrations(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ws = active_ws(&state).await;
    let sessions = state
        .orchestration
        .list_published(&ws)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::to_value(sessions).unwrap_or(json!([]))))
}

/// GET /v1/orchestration/sessions/{id}：编排会话全量（**定义态**：图结构 + 会话级状态；运行态经 WS run_state/增量事件推送）。
pub async fn get_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let session = state
        .orchestration
        .get(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(&session).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// PATCH /v1/orchestration/sessions/{id}：更新元信息（名称/描述，至少一项）。
///
/// `description` 传空串清除描述。
pub async fn rename_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let name = body.get("name").and_then(|v| v.as_str()).map(String::from);
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .map(String::from);
    if name.is_none() && description.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing name or description".to_string(),
        ));
    }
    // 名称校验前置：空/纯空白名称是请求语义错误，应返回 400 而非 404。
    if name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err((StatusCode::BAD_REQUEST, "编排名称不能为空".to_string()));
    }
    let session = state
        .orchestration
        .rename(&id, name, description)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(&session).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// DELETE /v1/orchestration/sessions/{id}：删除（含独立工作空间；运行中先取消）。
pub async fn delete_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .orchestration
        .delete(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// PUT /v1/orchestration/sessions/{id}/graph：更新编排图（唯一性/引用/环校验）。
pub async fn update_orchestration_graph(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(graph): Json<OrchestrationGraph>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let session = state
        .orchestration
        .update_graph(&id, graph)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&session).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/orchestration/sessions/{id}/run：运行编排（后台执行，进度走 WS）。
///
/// body 可选：`target_node_id`（跑到指定节点）、`force_rerun`（全量重跑）、
/// `inputs`（运行入参 `{ "<var>": value }`；text 为字符串，image 为本地路径
/// 或路径数组，经 Start 节点变量声明校验，对齐 Dify run inputs）。
pub async fn run_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (target_node_id, force_rerun, inputs) = body
        .map(|Json(v)| {
            (
                v.get("target_node_id")
                    .and_then(|t| t.as_str())
                    .map(String::from),
                v.get("force_rerun")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                v.get("inputs").cloned().unwrap_or(Value::Null),
            )
        })
        .unwrap_or((None, false, Value::Null));
    state
        .orchestration
        .run(&id, target_node_id, force_rerun, inputs)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/orchestration/sessions/{id}/stop：停止运行中的编排。
pub async fn stop_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .orchestration
        .stop(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/orchestration/sessions/{id}/runs/{run_id}/human-input：提交 HITL 表单。
///
/// body：`{ node_id, values: { "<field.key>": value } }`。校验 required/Select
/// 选项后回填节点输出并触发增量续跑（对齐 Dify human_input 提交回调）。
pub async fn submit_orchestration_human_input(
    State(state): State<SharedState>,
    Path((id, run_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (node_id, values) = body
        .map(|Json(v)| {
            (
                v.get("node_id")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string(),
                v.get("values")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            )
        })
        .unwrap_or_default();
    if node_id.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "缺少 node_id".to_string()));
    }
    state
        .orchestration
        .submit_human_input(&id, &run_id, &node_id, values)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/orchestration/sessions/{id}/publish：发布当前草稿图为不可变版本。
///
/// body 可选：`note`（发布说明）。返回 PublishInfo（版本号会话内单调 +1；
/// 快照图落盘 `<sessionId>/published.json`，invoke 一律运行快照）。
pub async fn publish_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let note = body.and_then(|Json(v)| v.get("note").and_then(|n| n.as_str()).map(String::from));
    let info = state
        .orchestration
        .publish(&id, note)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/orchestration/sessions/{id}/publish：读取发布信息（未发布返回 null）。
pub async fn get_orchestration_publish(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = state
        .orchestration
        .publish_info(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(info).unwrap_or(json!(null))))
}

/// POST /v1/orchestration/sessions/{id}/invoke：调用已发布编排（blocking）。
///
/// body 可选：`inputs`（`{ "<var>": value }`，键须匹配发布时 Start 节点声明的
/// 变量；text 为字符串，image 为本地路径或路径数组）。运行发布快照图并等待
/// 终态，返回 RunState；未发布返回 400。
pub async fn invoke_orchestration_session(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let inputs = body
        .and_then(|Json(v)| v.get("inputs").cloned())
        .unwrap_or(Value::Null);
    let run = state
        .orchestration
        .invoke(&id, inputs)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let mut payload = serde_json::to_value(&run)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 有声明输出时顶层追加合并后的 {name: value} 结构化结果（对齐 Dify
    // workflow outputs；前端 RunState 契约保持兼容，仅多一个可选字段）。
    let structured = run.structured_outputs();
    if !structured.is_empty() {
        payload["outputs"] = Value::Object(structured);
    }
    Ok(Json(payload))
}

/// GET /v1/orchestration/sessions/{id}/versions：版本历史列表（version 倒序）。
pub async fn list_orchestration_versions(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let versions = state
        .orchestration
        .list_versions(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(versions).unwrap_or(json!([]))))
}

/// GET /v1/orchestration/sessions/{id}/versions/{version}：版本快照（含图，只读查看）。
pub async fn get_orchestration_version(
    State(state): State<SharedState>,
    Path((id, version)): Path<(String, u32)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let snapshot = state
        .orchestration
        .get_version(&id, version)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(&snapshot).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/orchestration/sessions/{id}/versions/{version}/rollback：回滚。
///
/// 将该版本图写回 draft（对齐 Dify「回滚 = 历史版本覆盖 draft」语义），
/// published 指针不动；回滚后需重新发布才会改变 invoke 行为。
pub async fn rollback_orchestration_version(
    State(state): State<SharedState>,
    Path((id, version)): Path<(String, u32)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .orchestration
        .rollback_to_version(&id, version)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "version": version })))
}

/// GET /v1/orchestration/sessions/{id}/runs：运行摘要列表（按开始时间倒序）。
pub async fn list_orchestration_runs(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let runs = state
        .orchestration
        .list_runs(&id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(runs).unwrap_or(json!([]))))
}

/// GET /v1/orchestration/sessions/{id}/runs/{run_id}：运行详情（终态 + journal 回放）。
pub async fn get_orchestration_run(
    State(state): State<SharedState>,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let detail = state
        .orchestration
        .run_detail(&id, &run_id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(&detail).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/orchestration/sessions/{id}/nodes/{node_id}/clear-chat：清空节点会话。
///
/// 移除节点聊天缓存与底层聊天会话，下一轮运行时重开全新上下文。
pub async fn clear_orchestration_node_chat(
    State(state): State<SharedState>,
    Path((id, node_id)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .orchestration
        .clear_node_chat(&id, &node_id)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/orchestration/sessions/{id}/nodes/{node_id}/test-run：单节点试运行。
///
/// body 可选：`inputs: {键: 值}`（键 = 入边 target_port/字段名，覆盖自动回填的
/// 上游变量）。试运行不落 run 历史、不广播 WS；失败返回 400 + 错误信息。
pub async fn test_run_orchestration_node(
    State(state): State<SharedState>,
    Path((id, node_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let inputs: std::collections::HashMap<String, Value> = body
        .and_then(|Json(v)| v.get("inputs").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let output = state
        .orchestration
        .test_run_node(&id, &node_id, inputs)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "output": output })))
}

/// GET /v1/orchestration/node-metadata：全部节点类型端口元数据。
///
/// 后端为唯一权威源：前端经此端点拉取缓存，避免两端硬编码分歧。
pub async fn orchestration_node_metadata() -> Json<Value> {
    let all = [
        NodeType::Start,
        NodeType::Llm,
        NodeType::Agent,
        NodeType::Router,
        NodeType::SemanticRouter,
        NodeType::Loop,
        NodeType::Join,
        NodeType::End,
        NodeType::TextInput,
        NodeType::TextAssign,
        NodeType::KnowledgeBase,
        NodeType::Assign,
        NodeType::Aggregator,
        NodeType::HumanInput,
        NodeType::Iteration,
        NodeType::IterationStart,
        NodeType::File,
        NodeType::Image,
        NodeType::Http,
        NodeType::Error,
        // 创作生成家族（12 变体；元数据见 model.rs default_metadata）。
        NodeType::TextToImage,
        NodeType::TextImageToImage,
        NodeType::ImageEdit,
        NodeType::TextToVideo,
        NodeType::TextImageToVideo,
        NodeType::ReferenceToVideo,
        NodeType::VideoEdit,
        NodeType::VoiceClone,
        NodeType::TextToSpeech,
        NodeType::MusicGeneration,
        NodeType::SpeechToText,
        NodeType::TextProcess,
        NodeType::ComfyWorkflow,
    ];
    let mut map = serde_json::Map::new();
    for nt in all {
        let type_name = serde_json::to_value(&nt)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let meta = nt.default_metadata();
        let kind: NodeKind = meta.kind;
        map.insert(
            type_name,
            json!({
                "node_type": nt,
                "kind": kind,
                "inputs": meta.inputs,
                "outputs": meta.outputs,
            }),
        );
    }
    Json(Value::Object(map))
}

/// GET /ws/orchestration/{id}：编排事件 WS 推送升级。
pub async fn orchestration_ws_upgrade(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"])
        .on_upgrade(move |socket| handle_orchestration_ws(socket, state, id))
}

/// 编排 WS 事件推送循环。
async fn handle_orchestration_ws(
    socket: axum::extract::ws::WebSocket,
    state: SharedState,
    id: String,
) {
    use futures_util::{SinkExt, StreamExt};

    let (mut sender, mut _receiver) = socket.split();
    let mut rx = match state.orchestration.subscribe(&id).await {
        Ok(rx) => rx,
        Err(e) => {
            let _ = sender
                .send(axum::extract::ws::Message::Text(
                    json!({ "kind": "error", "message": e }).to_string().into(),
                ))
                .await;
            return;
        }
    };
    // 连接建立即推送会话与最近运行态全量（前端冷启动对齐）。
    if let Ok(session) = state.orchestration.get(&id).await {
        if let Ok(payload) = serde_json::to_string(&OrchestrationEvent::Session { session }) {
            let _ = sender
                .send(axum::extract::ws::Message::Text(payload.into()))
                .await;
        }
    }
    // 运行态全量同步：执行中取实时值，否则取最近一次 run 的终态。
    if let Ok(Some(run)) = state.orchestration.current_run_state(&id).await {
        if let Ok(payload) = serde_json::to_string(&OrchestrationEvent::RunState { run }) {
            let _ = sender
                .send(axum::extract::ws::Message::Text(payload.into()))
                .await;
        }
    }
    loop {
        match rx.recv().await {
            Ok(event) => {
                let payload = serde_json::to_string(&event).unwrap_or_else(|_| "{}".into());
                if sender
                    .send(axum::extract::ws::Message::Text(payload.into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
