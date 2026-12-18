//! 会话与智能体广场端点。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_server::agents::{compile_system_prompt, AgentInput, AgentSource};
use ava_server::sessions::{
    ApprovalTier, AttachmentInput, MentionInput, SendOutcome, WorkflowState,
};
use ava_server::ws::{handle_session_ws, WsMessagesSnapshot};

use crate::SharedState;
use ava_server::middleware::Identity;

/// GET /v1/sessions：列出所有**未归档**会话（按更新时间倒序）。
pub async fn list_sessions(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let sessions = state.sessions.list(identity.partition()).await;
    Json(serde_json::to_value(sessions).unwrap_or(json!([])))
}

/// GET /v1/sessions/archived：列出所有已归档会话（按归档时间倒序）。
///
/// 设置页「历史归档」数据源：归档会话在此可恢复（unarchive）或彻底删除。
pub async fn list_archived_sessions(
    State(state): State<SharedState>,
    identity: Identity,
) -> Json<Value> {
    let sessions = state.sessions.list_archived(identity.partition()).await;
    Json(serde_json::to_value(sessions).unwrap_or(json!([])))
}

/// POST /v1/sessions/{id}/archive：归档会话（只写标记，不删数据）。
pub async fn archive_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = state
        .sessions
        .archive(identity.partition(), &id)
        .await
        .map_err(|e| {
            if e.contains("未知会话") {
                (StatusCode::NOT_FOUND, e)
            } else if e.contains("正在运行") {
                (StatusCode::CONFLICT, e)
            } else {
                (StatusCode::BAD_REQUEST, e)
            }
        })?;
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/sessions/{id}/unarchive：取消归档（原位恢复）。
pub async fn unarchive_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = state
        .sessions
        .unarchive(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/sessions：创建会话（可选 workspace_path / session_type / title）。
///
/// `title` 为显式标题：创建后立即落为会话标题（程序化创建方需要稳定可读的
/// 名字）；此类会话此后**不参与**首条消息自动命名（`autotitle::needs_title`
/// 只接管空标题与占位「新会话」），因此自动标题不会覆盖显式标题。
#[tracing::instrument(name = "session.create", skip_all)]
pub async fn create_session(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let workspace_path = body.get("workspace_path").and_then(|v| v.as_str());
    let session_type = body
        .get("session_type")
        .and_then(|v| v.as_str())
        .unwrap_or("chat");
    // 显式标题：空白视同未指定（沿用占位「新会话」，交由自动命名接管）。
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty());
    // 交互会话（chat，含缺省）走 lazy creation：未发送消息不落盘（对齐 dsh）；
    // 其余类型为程序化创建方，保持创建即落盘。
    let info = if session_type == "chat" {
        state
            .sessions
            .create_chat(identity.partition(), workspace_path)
            .await
    } else {
        state
            .sessions
            .create(identity.partition(), workspace_path, session_type)
            .await
    }
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let info = match title {
        Some(title) => state
            .sessions
            .rename(identity.partition(), &info.id, title)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?,
        None => info,
    };
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/butler/session：发现 butler 常驻会话（悬浮窗专属发现端点）。
/// butler 类型被 `GET /v1/sessions` 主列表排除（设计 D1），悬浮窗经此端点
/// 以会话 meta 权威检索；未装配返回 `{"id": null}`。
pub async fn get_butler_session(
    State(state): State<SharedState>,
    identity: Identity,
) -> Json<Value> {
    let id = state.sessions.find_session_id_by_type(
        identity.partition(),
        ava_server::butler::BUTLER_SESSION_TYPE,
    );
    // 透出最近一次装配失败原因（UX 评审 P0-1）：未装配 + 有失败记录时，前端
    // 据此渲染差异化状态（未配置模型 → 前往设置；装配故障 → 原因 + 重试），
    // 替代此前不分原因的「管家尚未就绪，稍后自动重试」。轮询可覆盖 WS 事件
    // 在连接建立前丢失的窗口。
    let activation_error = state
        .seat
        .current()
        .filter(|owner| owner.is_seat(identity.partition()))
        .and_then(|owner| owner.activation_error());
    Json(json!({ "id": id, "activation_error": activation_error }))
}

/// GET /v1/sessions/{id}：获取会话信息。
pub async fn get_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = state
        .sessions
        .get(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// PATCH /v1/sessions/{id}：重命名会话。
#[tracing::instrument(name = "session.rename", skip_all, fields(session_id = %id))]
pub async fn rename_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing title".to_string()))?;
    let info = state
        .sessions
        .rename(identity.partition(), &id, title)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/sessions/{id}/fork：从指定消息创建分支会话（独立新会话）。
///
/// body：`{ "message_id": string, "title"?: string }`；`message_id` 为 transcript
/// item uuid（前端 `Message.id`），新会话复制截至该消息（含）的历史。
#[tracing::instrument(name = "session.fork", skip_all, fields(session_id = %id))]
pub async fn fork_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let message_id = body
        .get("message_id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing message_id".to_string()))?
        .to_string();
    let title = body.get("title").and_then(|v| v.as_str()).map(String::from);
    let info = state
        .sessions
        .fork_session(identity.partition(), &id, &message_id, title)
        .await
        .map_err(|e| {
            if e.contains("未知会话") {
                (StatusCode::NOT_FOUND, e)
            } else if e.contains("运行中") {
                (StatusCode::CONFLICT, e)
            } else {
                (StatusCode::BAD_REQUEST, e)
            }
        })?;
    Ok(Json(serde_json::to_value(info).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// DELETE /v1/sessions/{id}：彻底删除会话（**仅限已归档会话**）。
///
/// 对齐 dsh 的两段式：归档 = 隐藏且可恢复；彻底删除 = 用户确认后的不可逆操作。
/// 未归档会话返回 409，前端需先归档。
#[tracing::instrument(name = "session.delete", skip_all, fields(session_id = %id))]
pub async fn delete_session(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .sessions
        .delete(identity.partition(), &id)
        .await
        .map_err(|e| {
            if e.contains("未知会话") {
                (StatusCode::NOT_FOUND, e)
            } else if e.contains("未归档") {
                (StatusCode::CONFLICT, e)
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, e)
            }
        })?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /v1/sessions/running：运行中会话清单（回合进行中 / 手动压缩中）。
///
/// 前端刷新 / 重连后拉取，恢复 isLoading 运行态（流式展开、占位、后续事件归组）。
pub async fn running_sessions(State(state): State<SharedState>) -> Json<Value> {
    let (ids, phases) = state.sessions.running_sessions().await;
    // `session_phases`（id → turn|compacting）供前端区分占用来源：压缩中不恢复
    // isLoading（终态事件错过窗口的刷新自愈，§9-2）。
    Json(json!({ "session_ids": ids, "session_phases": phases }))
}

/// GET /v1/sessions/{id}/approvals：读取会话未决审批/提问事件。
///
/// 前端切换会话 / 刷新时拉取，回填 ApprovalCard / QuestionPopover 等运行态；
/// 引擎重启后未决表为空，返回空数组即自然一致。
pub async fn session_approvals(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Json<Value> {
    let events = state.sessions.pending_approval_events(&id);
    match serde_json::to_value(events) {
        Ok(events) => Json(json!({ "events": events })),
        Err(e) => Json(json!({ "events": [], "error": e.to_string() })),
    }
}

/// GET /v1/sessions/{id}/queue：读取会话未消费的排队/插话条目（B-3 队列恢复）。
///
/// 前端刷新 / 切会话时拉取，重建 QueueDock——否则排队条目在 UI 上消失且用户
/// 无从得知它们仍会被消费。句柄未装载时按 journal 重放重建（不触发装配）。
pub async fn session_queue(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Json<Value> {
    let entries = state.sessions.queue_snapshot(identity.partition(), &id).await;
    match serde_json::to_value(entries) {
        Ok(entries) => Json(json!({ "entries": entries })),
        Err(e) => Json(json!({ "entries": [], "error": e.to_string() })),
    }
}

/// 会话消息分页参数（对齐群聊 `ListMessagesParams` 先例）。
#[derive(Deserialize)]
pub struct SessionMessagesParams {
    #[serde(default)]
    pub limit: Option<usize>,
    /// 游标：已加载最旧消息的 transcript uuid（缺省 = 最新一页）。
    #[serde(default)]
    pub before: Option<String>,
}

/// GET /v1/sessions/{id}/messages：读取会话消息。
///
/// 无 `limit` 时返回全量裸数组（画布内嵌等旧调用兼容）；带 `limit` 时启用游标
/// 分页（`before` = 已加载最旧消息 uuid，缺省收最新一页；limit 单位为轮次，
/// user 消息开启一轮，页边界不切割轮次），返回 `{ messages, has_more }`，
/// 消息按时间升序。
pub async fn session_messages(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Query(params): Query<SessionMessagesParams>,
) -> Result<Json<Value>, (StatusCode, String)> {
    match params.limit {
        None => {
            let messages = state
                .sessions
                .messages(identity.partition(), &id)
                .map_err(|e| (StatusCode::NOT_FOUND, e))?;
            Ok(Json(serde_json::to_value(messages).map_err(|e| {
                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            })?))
        }
        Some(limit) => {
            let (messages, has_more) = state
                .sessions
                .messages_page(
                    identity.partition(),
                    &id,
                    limit.clamp(1, 50),
                    params.before.as_deref(),
                )
                .map_err(|e| {
                    if e.starts_with("分页游标不存在") {
                        (StatusCode::BAD_REQUEST, e)
                    } else {
                        (StatusCode::NOT_FOUND, e)
                    }
                })?;
            Ok(Json(json!({ "messages": messages, "has_more": has_more })))
        }
    }
}

/// GET /v1/sessions/{id}/todos：读取会话待办快照（会话恢复时前端拉取）。
pub async fn session_todos(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let todos = state
        .sessions
        .todos(identity.partition(), &id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "todos": todos })))
}

/// GET /v1/sessions/{id}/context-usage：读取最近一次落盘的上下文占用快照。
///
/// 会话恢复时前端拉取，页面刷新 / 进程重启后无需等下一轮 turn_end
/// 即可恢复输入区上下文占比 pill；无任何快照返回 `null`。
pub async fn session_context_usage(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let usage = state
        .sessions
        .context_usage(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "context_usage": usage })))
}

/// POST /v1/sessions/{id}/send：发送消息并启动回合。
pub async fn session_send(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let text = body
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing text".to_string()))?
        .to_string();
    let model = body.get("model").and_then(|v| v.as_str()).map(String::from);
    // 会话级思考强度覆盖（对话输入区档位，对齐 dsh）：缺失/null = 跟随模型 caps。
    let reasoning_effort = match body.get("reasoning_effort") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(serde_json::from_value::<ava_providers::ReasoningEffort>(
            v.clone(),
        ))
        .transpose()
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                format!("reasoning_effort 解析失败: {e}"),
            )
        })?,
    };
    let directive = body.get("directive").and_then(|v| v.as_str());
    let attachments = body
        .get("attachments")
        .map(|v| serde_json::from_value::<Vec<AttachmentInput>>(v.clone()))
        .transpose()
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                format!("attachments 解析失败: {e}"),
            )
        })?
        .unwrap_or_default();
    let mentions = body
        .get("mentions")
        .map(|v| serde_json::from_value::<Vec<MentionInput>>(v.clone()))
        .transpose()
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("mentions 解析失败: {e}")))?
        .unwrap_or_default();
    let context = body
        .get("context")
        .and_then(|v| v.as_str())
        .map(String::from);
    // 强推（设计 §三 Force）：忙碌时取消当前回合，本输入暂存待 run 收尾由宿主
    // 拉起新回合消费（响应 `forced=true`）。忙碌中普通提交自动路由排队
    // （交互自动路由 G2），无客户端 mode 参数。
    let force = body
        .get("force")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let outcome = state
        .sessions
        .send(
            identity.partition(),
            &id,
            text,
            model,
            reasoning_effort,
            directive,
            attachments,
            mentions,
            context,
            force,
        )
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    // queued=true 表示消息已排队等待下一轮（回合进行中，交互自动路由）；
    // item_id 供撤回/编辑/提升定位。forced=true 表示强推受理：当前回合已取消，
    // 消息将作为新回合落盘渲染。
    let queued = matches!(outcome, SendOutcome::Queued { .. });
    let forced = matches!(outcome, SendOutcome::Forced);
    let item_id = match outcome {
        SendOutcome::Queued { item_id } => Some(item_id),
        SendOutcome::Started | SendOutcome::Forced => None,
    };
    Ok(Json(
        json!({ "ok": true, "queued": queued, "forced": forced, "item_id": item_id }),
    ))
}

/// POST /v1/sessions/{id}/interrupt：中断当前回合。
pub async fn session_interrupt(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .sessions
        .interrupt(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// DELETE /v1/sessions/{id}/steering/{item_id}：撤回尚未注入的插话（live-only）。
///
/// 已注入 / 不存在 → 409（对齐设计「已注入不可撤回」）。
pub async fn session_cancel_steering(
    State(state): State<SharedState>,
    identity: Identity,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    match state
        .sessions
        .cancel_steering(identity.partition(), &id, &item_id)
        .await
    {
        Ok(true) => Ok(Json(json!({ "ok": true }))),
        Ok(false) => Err((
            StatusCode::CONFLICT,
            "插话已注入或不存在，无法撤回".to_string(),
        )),
        Err(e) => Err((StatusCode::BAD_REQUEST, e)),
    }
}

/// PATCH /v1/sessions/{id}/steering/{item_id}：编辑尚未注入的插话（保持队列顺序）。
///
/// 已注入 / 不存在 → 409。
pub async fn session_edit_steering(
    State(state): State<SharedState>,
    identity: Identity,
    Path((id, item_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let text = body
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing text".to_string()))?
        .to_string();
    match state
        .sessions
        .edit_steering(identity.partition(), &id, &item_id, text)
        .await
    {
        Ok(true) => Ok(Json(json!({ "ok": true }))),
        Ok(false) => Err((
            StatusCode::CONFLICT,
            "插话已注入或不存在，无法编辑".to_string(),
        )),
        Err(e) => Err((StatusCode::BAD_REQUEST, e)),
    }
}

/// POST /v1/sessions/{id}/steering/{item_id}/promote：提升排队消息为插话。
///
/// 仅回合进行中且条目在 follow_up 队列时可操作；不在队列 / 已注入 → 409。
pub async fn session_promote_steering(
    State(state): State<SharedState>,
    identity: Identity,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, String)> {
    match state
        .sessions
        .promote_steering(identity.partition(), &id, &item_id)
        .await
    {
        Ok(true) => Ok(Json(json!({ "ok": true }))),
        Ok(false) => Err((
            StatusCode::CONFLICT,
            "消息已注入或不在排队队列，无法提升".to_string(),
        )),
        Err(e) => Err((StatusCode::BAD_REQUEST, e)),
    }
}

/// POST /v1/sessions/{id}/compact：手动压缩会话上下文。
///
/// 压缩过程经 WS 事件推送（`Compacting` / `CompactionFinished` / `Compacted` 等）；
/// 回合进行中返回 400。
pub async fn session_compact(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .sessions
        .compact(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/sessions/{id}/retry：重试会话末轮（仅可重试错误回合）。
///
/// 不追加用户输入、不产生新提问：后端把血缘叶子回拨到末条用户消息后以空输入
/// 续跑（对齐 dsh manual continuation），旧错误条目 append-only 保留；事件经
/// WS 推送（`TurnStart source=retry` 起）。
/// 会话忙 / 末轮非可重试错误返回 400。可选 body `{ model, reasoning_effort }`：
/// 使用当前选择的模型与思考档位（均缺省回退会话/模型默认）。
#[derive(serde::Deserialize)]
pub(crate) struct RetryBody {
    model: Option<String>,
    reasoning_effort: Option<ava_providers::ReasoningEffort>,
}

pub async fn session_retry(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    body: Option<Json<RetryBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let (model, reasoning_effort) = match body {
        Some(Json(b)) => (b.model, b.reasoning_effort),
        None => (None, None),
    };
    state
        .sessions
        .retry(identity.partition(), &id, model, reasoning_effort)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /v1/sessions/{id}/approval-tier：查询会话审批档位（两轴之一）。
pub async fn get_approval_tier(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Json<Value> {
    let tier = state.sessions.mode_tier(identity.partition(), &id);
    Json(json!({ "sessionId": id, "tier": tier.as_str() }))
}

/// POST /v1/sessions/{id}/approval-tier：切换会话审批档位（不影响工作流状态轴）。
///
/// body：`{ "tier": "manual" | "auto" | "full" | "custom" }`。
pub async fn set_approval_tier(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tier_str = body
        .get("tier")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing tier".to_string()))?;
    let tier = ApprovalTier::from_tier_str(tier_str).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            format!("未知审批档位: {tier_str}（合法值: manual, auto, full, custom）"),
        )
    })?;
    state
        .sessions
        .set_mode_tier(identity.partition(), &id, tier);
    Ok(Json(
        json!({ "ok": true, "sessionId": id, "tier": tier.as_str() }),
    ))
}

/// GET /v1/sessions/{id}/workflow-state：查询会话工作流状态（两轴之一）。
///
/// Plan 状态下附带你 `planFile`（计划文件工作区相对路径，G3 计划文件机制）。
pub async fn get_workflow_state(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Json<Value> {
    let workflow = state.sessions.mode_workflow(identity.partition(), &id);
    let plan_file = if workflow == WorkflowState::Plan {
        state
            .sessions
            .session_modes()
            .state_for(&id)
            .plan_file_rel()
    } else {
        None
    };
    Json(json!({ "sessionId": id, "workflow": workflow.as_str(), "planFile": plan_file }))
}

/// POST /v1/sessions/{id}/workflow-state：切换会话工作流状态（不影响审批档位轴）。
///
/// body：`{ "workflow": "normal" | "plan" }`。`plan` 状态下主会话与子智能体
/// 仅限只读工具（非只读工具直接拒绝，不产生审批请求）。
pub async fn set_workflow_state(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let workflow_str = body
        .get("workflow")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing workflow".to_string()))?;
    let workflow = match workflow_str {
        "normal" => WorkflowState::Normal,
        "plan" => WorkflowState::Plan,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("未知工作流状态: {workflow_str}（合法值: normal, plan）"),
            ))
        }
    };
    state
        .sessions
        .set_mode_workflow(identity.partition(), &id, workflow);
    Ok(Json(
        json!({ "ok": true, "sessionId": id, "workflow": workflow.as_str() }),
    ))
}

/// GET /v1/sessions/{id}/permission-rules：查询会话自定义审批规则。
pub async fn get_permission_rules(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Json<Value> {
    state
        .sessions
        .ensure_mode_hydrated(identity.partition(), &id);
    let rules = state.sessions.session_modes().rules_of(&id);
    Json(serde_json::to_value(rules).unwrap_or(json!({})))
}

/// POST /v1/sessions/{id}/permission-rules：更新会话自定义审批规则（按工作空间落盘）。
///
/// body：`SessionRuleSet`（rules / risk_overrides）。
pub async fn set_permission_rules(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rules = serde_json::from_value(body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid rules: {e}")))?;
    state
        .sessions
        .ensure_mode_hydrated(identity.partition(), &id);
    state.sessions.session_modes().set_rules(&id, rules);
    Ok(Json(json!({ "ok": true, "sessionId": id })))
}

/// GET /v1/sessions/{id}/plan-file：查询会话计划文件（G3 计划文件机制）。
///
/// 返回 `{ path, absolutePath, exists, content }`（`path` 为工作区相对路径，
/// `absolutePath` 供 Tauri 端 `openPath` 打开）；无计划文件派生源时 404。
pub async fn get_plan_file(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .sessions
        .ensure_mode_hydrated(identity.partition(), &id);
    let st = state.sessions.session_modes().state_for(&id);
    let Some(rel) = st.plan_file_rel() else {
        return Err((StatusCode::NOT_FOUND, "no plan file for session".into()));
    };
    let abs = st.plan_file_abs();
    let exists = abs.as_ref().is_some_and(|p| p.exists());
    let content = if exists {
        abs.as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default()
    } else {
        String::new()
    };
    Ok(Json(json!({
        "path": rel,
        "absolutePath": abs.as_ref().map(|p| p.to_string_lossy()),
        "exists": exists,
        "content": content,
    })))
}

/// GET /v1/sessions/{id}/agent：查询会话当前绑定的智能体（切换器回显）。
///
/// `agent: null` / `isMain: true` 表示默认主智能体。
pub async fn get_session_agent(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let info = state
        .sessions
        .get(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let agent = info.agent_type.as_deref().and_then(|t| state.agents.get(t));
    Ok(Json(json!({
        "sessionId": info.id,
        "agent": agent,
        "isMain": agent.is_none(),
    })))
}

/// POST /v1/sessions/{id}/agent：切换会话主线程智能体绑定（会话级持久化）。
///
/// body `agent_type` 为 null / 空串 = 切回主智能体；响应含最终绑定
/// `{ ok, agent, isMain }`，前端可免二次查询。
pub async fn session_set_agent(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let agent_type = body
        .get("agent_type")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let def = match &agent_type {
        Some(t) => Some(
            state
                .agents
                .get(t)
                .ok_or((StatusCode::NOT_FOUND, format!("未知智能体: {t}")))?,
        ),
        None => None,
    };
    state
        .sessions
        .set_agent(identity.partition(), &id, agent_type.as_deref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(
        json!({ "ok": true, "agent": def, "isMain": def.is_none() }),
    ))
}

/// PUT /v1/sessions/{id}/model-selection：设置会话内模型选择（会话级持久化，P1-h）。
///
/// body `{ model: string }`：`{provider}:{model_id}` 全量 id（空串清除 = 回退全局
/// 默认）；模型须存在且 enabled（404 / 400），校验通过后写入 sessions_meta.json。
pub async fn set_model_selection(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let raw = body
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let model = if raw.is_empty() {
        None
    } else {
        let rec = state
            .models
            .get(identity.partition(), raw)
            .ok_or((StatusCode::NOT_FOUND, format!("未知模型: {raw}")))?;
        if !rec.enabled {
            return Err((StatusCode::BAD_REQUEST, format!("模型已禁用: {raw}")));
        }
        Some(rec.id)
    };
    state
        .sessions
        .set_model_selection(identity.partition(), &id, model.as_deref())
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "modelSelection": model })))
}

/// GET /v1/agents：列出智能体（可选 ?source=builtin|user|project 过滤）。
pub async fn list_agents(
    State(state): State<SharedState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let source = params.get("source").and_then(|s| match s.as_str() {
        "builtin" => Some(AgentSource::BuiltIn),
        "user" => Some(AgentSource::User),
        "project" => Some(AgentSource::Project),
        _ => None,
    });
    let agents = state.agents.list(source);
    Json(serde_json::to_value(agents).unwrap_or(json!([])))
}

/// GET /v1/agents/{agent_type}：智能体详情（含编译后系统提示词）。
pub async fn get_agent(
    State(state): State<SharedState>,
    Path(agent_type): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let def = state
        .agents
        .get(&agent_type)
        .ok_or((StatusCode::NOT_FOUND, format!("未知智能体: {agent_type}")))?;
    let mut v = serde_json::to_value(&def).unwrap_or(json!({}));
    v["system_prompt"] = json!(compile_system_prompt(&def));
    Ok(Json(v))
}

/// POST /v1/agents：创建智能体。
pub async fn create_agent(
    State(state): State<SharedState>,
    Json(input): Json<AgentInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let def = state.agents.create(input).map_err(|e| {
        let code = if e.contains("已存在") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        (code, e)
    })?;
    Ok(Json(serde_json::to_value(&def).unwrap_or(json!({}))))
}

/// PATCH /v1/agents/{agent_type}：更新智能体。
pub async fn update_agent(
    State(state): State<SharedState>,
    Path(agent_type): Path<String>,
    Json(input): Json<AgentInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let def = state
        .agents
        .update(&agent_type, input)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(serde_json::to_value(&def).unwrap_or(json!({}))))
}

/// DELETE /v1/agents/{agent_type}：删除智能体（内置拒绝）。
pub async fn delete_agent(
    State(state): State<SharedState>,
    Path(agent_type): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let removed = state
        .agents
        .delete(&agent_type)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("未知智能体: {agent_type}")));
    }
    Ok(Json(json!({ "ok": true })))
}

/// WS 会话订阅升级查询参数（演进 B）：`window` = 尾窗轮数——传入即下发尾窗
/// 快照（`cursor` + `has_more` 随发，复用 HTTP 分页同一轮计切窗）；缺省 =
/// 全量快照（现状不变，旧客户端与 Canvas 内嵌聊天兼容路径）。
#[derive(Deserialize)]
pub struct SessionWsParams {
    #[serde(default)]
    pub window: Option<usize>,
}

/// GET /ws/session/{id}：升级 WS，订阅该会话事件流并推送。
///
/// 订阅先于快照读取：rx 缓冲自订阅瞬间累积，快照与缓冲窗口的重叠由前端
/// 按 uuid 幂等合并（upsert 同 uuid 同内容 / turn_start uuid 去重）。
/// 快照帧（`messages_state`）供断线重连 / 后加入者直接对齐 live 态（pi
/// 快照语义），无需事件游标重放——演进 B：带 `window` 参数（轮数，clamp
/// 1..=50 与 HTTP 分页一致）下发尾窗快照（`cursor` = 窗口最旧消息 uuid +
/// `has_more`，切窗与 HTTP `messages_page` 同源），缺省保持全量快照兼容路径。
/// 投影基线帧（`projection_baseline`，Phase 3）同序随发：此后仅接受
/// `as_of_seq` 更大的 `projection_delta`，缓冲窗口内的陈旧 delta 由前端按
/// 水位丢弃防回退。基线读取失败降级为 None（不发帧，前端 pill 走既有 REST
/// 拉取兜底）。
pub async fn session_ws_upgrade(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Query(params): Query<SessionWsParams>,
    ws: axum::extract::WebSocketUpgrade,
) -> Result<axum::response::Response, (StatusCode, String)> {
    let rx = state
        .sessions
        .subscribe(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let brx = state
        .sessions
        .subscribe_browser(identity.partition(), &id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    // 快照产出口（演进 B 两形态）：全量 = `messages` 同源投影；尾窗 =
    // `messages_page`（before=None 自末尾收窗），`cursor` 取窗口最旧消息 uuid。
    let snapshot = match params.window {
        None => WsMessagesSnapshot {
            messages: state
                .sessions
                .messages(identity.partition(), &id)
                .unwrap_or_default(),
            cursor: None,
            has_more: None,
        },
        Some(turns) => {
            let (messages, has_more) = state
                .sessions
                .messages_page(identity.partition(), &id, turns.clamp(1, 50), None)
                .unwrap_or_default();
            let cursor = messages.first().map(|m| m.id.clone());
            WsMessagesSnapshot {
                messages,
                cursor,
                has_more: Some(has_more),
            }
        }
    };
    let baseline = state
        .sessions
        .projection_baseline(identity.partition(), &id)
        .unwrap_or_default();
    // 回显 subprotocol：前端以 ["ava", <token>] 作为子协议发起连接，浏览器按
    // RFC 6455 / WHATWG 要求服务端必须从请求列表中选定并回显，否则立即 fail
    // 连接（表象为无限重连、收不到任何实时流式事件）。axum 仅回显客户端请求
    // 列表内的匹配项；curl 等未声明子协议的客户端不受影响。
    Ok(ws
        .protocols(["ava"])
        .on_upgrade(move |socket| handle_session_ws(socket, rx, brx, snapshot, baseline)))
}
