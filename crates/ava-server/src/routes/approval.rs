//! 信任 / 授权 / 审批 / 提问 / 计划回填端点。

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_computer::AppIdentity;
use ava_server::approval::ws_approver::ReplyMatch;
use ava_server::sessions::autotitle::title_from;
use ava_server::sessions::{Capability, SessionModeState};
use ava_server::ws::handle_ws;

use crate::SharedState;
use ava_server::middleware::Identity;

pub async fn workspace_trust(State(state): State<SharedState>) -> Json<Value> {
    let status = state
        .trust
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .status(&state.workspace_root);
    Json(json!({ "trusted": matches!(status, ava_server::TrustStatus::Trusted) }))
}

pub async fn set_workspace_trust(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let trusted = body
        .get("trusted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    state
        .trust
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set(&state.workspace_root, trusted)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn get_grants(State(state): State<SharedState>) -> Json<Value> {
    let g = state
        .grants
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Json(json!({
        "tools": g.tools.iter().collect::<Vec<_>>(),
        "commands": g.commands.iter().collect::<Vec<_>>(),
    }))
}

/// 回填后广播收敛终态（`ApprovalResolved`）：按恢复表移除结果逐会话直投。
/// 陈旧回填（审批器已无登记、恢复表仍挂着）同样清表并广播 `cancelled`——
/// 消除幻影卡（回填 404 路径此前不清恢复表，卡片在切回会话时被重新挂回）。
fn broadcast_resolved(
    state: &SharedState,
    owners: Vec<String>,
    kind: &'static str,
    key: &str,
    outcome: &str,
) {
    for owner in owners {
        state.sessions.send_session_event(
            &owner,
            ava_server::session_run::SessionEvent::ApprovalResolved {
                kind: kind.to_string(),
                key: key.to_string(),
                outcome: outcome.to_string(),
            },
        );
    }
}

/// 读取回填载荷中的 session_id（缺省空串；组合键拼接用）。
fn session_id_of(body: &Value) -> String {
    body.get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

/// 回填命中项的目标应用身份（ADR-018 D2）：优先用回填时由 `ref` / `window_title`
/// 反查出的 `app_key`（模型未携带 `app_id` 时仍可落盘），否则退回 `arguments.app_id`
/// 反查。`unknown`（未识别目标）不参与应用级信任，返回 `None`。
fn reply_app_identity(reply: &ReplyMatch) -> Option<AppIdentity> {
    match (reply.app_key.clone(), reply.app_id.clone()) {
        (Some(app_key), Some(app_id)) if app_key != ava_computer::UNKNOWN_APP_KEY => {
            Some(AppIdentity {
                app_id,
                app_key,
                exe_path: reply.exe_path.clone().unwrap_or_default(),
            })
        }
        _ => reply
            .app_id
            .as_deref()
            .and_then(ava_computer::resolve_app_identity),
    }
}

/// 会话两轴状态（先水合，防旁路缺省创建使重启后 plan 门禁丢失）；会话不存在
/// 或读元数据失败时返回 `None`（会话级信任不生效，仅本次放行）。
async fn mode_state_of(
    state: &SharedState,
    identity: &Identity,
    session_id: &str,
) -> Option<Arc<SessionModeState>> {
    use std::path::Path;
    let info = state
        .sessions
        .get(identity.partition(), session_id)
        .await
        .ok()?;
    state
        .sessions
        .ensure_mode_hydrated(identity.partition(), session_id);
    Some(
        state
            .sessions
            .session_modes()
            .state_for_workspace(session_id, Path::new(&info.workspace_path)),
    )
}

/// POST /v1/approvals/reply：前端回填审批决策。
///
/// 载荷：`{ session_id, decision, tool_call_id, answer?, granted? }`。
/// 将 `decision` 映射为 `ApprovalOutcome` 并回填到 `WsApprover` 的待审批表，
/// 解除引擎 `authorize` 的 await。若 `tool_call_id` 缺失或未在等待中则返回 404。
///
/// `always_tool` / `always_command` 决策额外持久化到工作空间审批规则
/// （`<workspace>/.ava/permission-rules.json`），使「始终允许该工具 / 命令」
/// 跨会话生效（AlwaysCommand 落命令前缀 allow 条目）。
///
/// `always_app` 决策（CUA 审批卡「总是允许此应用」，ADR-003 D8 / ADR-005）只
/// 放行本次调用，并把目标应用写入 `always/allow` 每应用授权；**不**落工具级
/// 会话授权，否则会在本会话内对所有应用免批。
///
/// `session_app` / `session_capability` 决策（ADR-018 D5/D6）把信任写进会话
/// 内存态（`SessionModeState`），不落任何磁盘文件，程序重启即失效。
pub async fn approval_reply(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    use std::path::Path;

    use ava_harness::tools::ApprovalOutcome;
    use ava_server::sessions::{Pattern, Rule, RuleBehavior};

    let tool_call_id = body
        .get("tool_call_id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing tool_call_id".to_string()))?
        .to_string();
    let session_id = body
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let decision = body.get("decision").and_then(|v| v.as_str());
    let outcome = match decision {
        Some("once") => ApprovalOutcome::Once,
        Some("always_tool") => ApprovalOutcome::AlwaysTool,
        Some("always_command") => ApprovalOutcome::AlwaysCommand,
        // 「总是允许此应用」（ADR-003 D8 / ADR-005）：只放行本次调用；持久化的
        // 应用级授权由下方副作用写入。不能映射为 AlwaysTool——那会让**所有**
        // 应用在本会话内免批，与该按钮语义相反。
        Some("always_app") => ApprovalOutcome::Once,
        // 「本会话允许此应用」/「本会话内不再询问此类目标」（ADR-018 D5/D6）：同样
        // 只放行本次调用，会话级信任写 `SessionModeState`（内存态，不落盘）。
        Some("session_app" | "session_capability") => ApprovalOutcome::Once,
        _ => ApprovalOutcome::Deny,
    };
    let always_app = decision == Some("always_app");
    let session_app = decision == Some("session_app");
    // 会话能力（ADR-018 D6）：`capability` 为必填；非法值在回填前即拒绝，避免
    // 「卡片已收敛但会话授权未生效」的静默不一致。
    let capability = if decision == Some("session_capability") {
        let raw = body.get("capability").and_then(|v| v.as_str()).ok_or((
            StatusCode::BAD_REQUEST,
            "missing capability".to_string(),
        ))?;
        Some(Capability::from_capability_str(raw).ok_or((
            StatusCode::BAD_REQUEST,
            format!("unknown capability: {raw}"),
        ))?)
    } else {
        None
    };

    let matched = {
        // 归属校验（阶段 C）：恢复表登记的会话即唯一合法回填方；session_id
        // 不一致拒绝（409），防误发/跨会话代批。表空（陈旧回填）不拦，走
        // 下方 cancelled 收敛路径。
        let owners = state.sessions.peek_pending_owners_by_call_id(&tool_call_id);
        if !owners.is_empty() && !owners.iter().any(|id| id == &session_id) {
            return Err((
                StatusCode::CONFLICT,
                format!("approval {tool_call_id} belongs to another session (pending under: {owners:?})"),
            ));
        }
        state.ws_approver.reply(&tool_call_id, outcome).await
    };
    // 同步移除未决审批（供 /v1/sessions/{id}/approvals 恢复的表）：匹配与否均
    // 调用——陈旧条目随回填兜底收敛；并广播 `ApprovalResolved` 终态供前端收卡。
    let outcome_str = if matched.is_some() {
        if outcome == ApprovalOutcome::Deny {
            "denied"
        } else {
            "approved"
        }
    } else {
        "cancelled"
    };
    let owners = state.sessions.resolve_pending_by_call_id(&tool_call_id);
    broadcast_resolved(&state, owners, "approval", &tool_call_id, outcome_str);
    // 「始终允许该工具 / 该命令」：写入工作空间常驻规则（跨会话生效）。
    if matches!(
        outcome,
        ApprovalOutcome::AlwaysTool | ApprovalOutcome::AlwaysCommand
    ) {
        if let Some(reply) = matched.as_ref() {
            if let Ok(info) = state.sessions.get(identity.partition(), &session_id).await {
                // 先水合两轴（防旁路缺省创建使重启后 plan 门禁丢失）。
                state
                    .sessions
                    .ensure_mode_hydrated(identity.partition(), &session_id);
                let modes = state.sessions.session_modes();
                let ws_state =
                    modes.state_for_workspace(&session_id, Path::new(&info.workspace_path));
                let mut rules = ws_state.rules();
                let new_rule = if outcome == ApprovalOutcome::AlwaysCommand {
                    reply.command.as_ref().map(|command| Rule {
                        tool: reply.tool_name.clone(),
                        pattern: Some(Pattern::Command(command.clone())),
                        behavior: RuleBehavior::Allow,
                    })
                } else {
                    Some(Rule::tool(reply.tool_name.clone(), RuleBehavior::Allow))
                };
                if let Some(rule) = new_rule {
                    if !rules.rules.contains(&rule) {
                        rules.rules.push(rule);
                        ws_state.set_rules(rules);
                    }
                }
            }
        }
    }
    // 会话级信任（ADR-018 D5/D6）：只写 `SessionModeState`（内存），既不落
    // `permission-rules.json` 也不落 `cua-consents.json`；新会话重新询问一次。
    if session_app && matched.is_some() {
        match matched.as_ref().and_then(reply_app_identity) {
            Some(ident) => {
                if let Some(mode_state) = mode_state_of(&state, &identity, &session_id).await {
                    mode_state.allow_session_app(&ident.app_key);
                }
            }
            None => eprintln!(
                "[ava-server] session_app: cannot resolve target app, approved once only"
            ),
        }
    }
    if let Some(capability) = capability {
        if matched.is_some() {
            if let Some(mode_state) = mode_state_of(&state, &identity, &session_id).await {
                mode_state.grant_capability(capability);
            }
        }
    }
    // 「总是允许此应用」（ADR-003 D8 / ADR-005 D2）：把目标应用写入 `always/allow`
    // 每应用授权，后续同应用的语义操作经免批分支（D7）放行，其他应用仍需审批。
    // 应用身份不可解析或回填未命中的，退化为一次性放行，不落任何持久授权（D4）。
    if always_app && matched.is_some() {
        match matched.as_ref().and_then(reply_app_identity) {
            Some(ident) => {
                if let Err(err) = state.cua_consents.set_in(
                    identity.partition(),
                    &ident.app_key,
                    ava_server::cua_consent::ConsentDecision::Allow,
                    ava_server::cua_consent::ConsentScope::Always,
                    &ident.app_id,
                    &ident.exe_path,
                ) {
                    eprintln!("[ava-server] per-app consent write failed: {err}");
                }
            }
            None => eprintln!(
                "[ava-server] always_app: cannot resolve target app, approved once only"
            ),
        }
    }
    if matched.is_none() {
        return Err((
            StatusCode::NOT_FOUND,
            format!("no pending approval for tool_call_id: {tool_call_id}"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/questions/answer：前端回填 `AskUserQuestion` 的回答。
///
/// 载荷：`{ session_id, tool_call_id, answer }`，`answer` 为用户回答的 JSON 字符串。
/// 将 `answer` 原样回填到 `WsQuestionAsker` 的待回答表，解除引擎 `ask` 的 await。
/// 若 `tool_call_id` 缺失或未在等待中则返回 404。
pub async fn question_answer(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tool_call_id = body
        .get("tool_call_id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing tool_call_id".to_string()))?
        .to_string();

    let answer = body
        .get("answer")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let matched = state.question_asker.answer(&tool_call_id, answer).await;
    // 同步移除未决提问（匹配与否均调用：陈旧条目随回填兜底收敛）+ 广播终态。
    let owners = state.sessions.resolve_pending_by_call_id(&tool_call_id);
    broadcast_resolved(
        &state,
        owners,
        "question",
        &tool_call_id,
        if matched { "answered" } else { "cancelled" },
    );
    if !matched {
        return Err((
            StatusCode::NOT_FOUND,
            format!("no pending question for tool_call_id: {tool_call_id}"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/directory/reply：前端回填 `RequestDirectory` 的授权决策。
///
/// 载荷：`{ session_id, key, granted }`，`key` 为请求的目录路径（引擎以 path 为键等待）。
/// 将 `granted` 回填到 `WsDirectoryRequester` 的待授权表，解除引擎 `request` 的 await。
/// 若 `key` 缺失或未在等待中则返回 404。
pub async fn directory_reply(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let key = body
        .get("key")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing key".to_string()))?
        .to_string();

    let granted = body
        .get("granted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    // 组合键回填（阶段 C）：装配侧以 `session_id + path` 登记等待，跨会话同
    // path 不再互相覆盖；错误会话的回填自然落 404。
    let scoped = ava_server::approval::scoped_interactive_key(&session_id_of(&body), &key);
    let matched = state.directory_requester.reply(&scoped, granted).await;
    // 同步移除未决目录授权（匹配与否均调用：陈旧条目随回填兜底收敛）+ 广播终态。
    let owners = state.sessions.resolve_pending_by_key(&key);
    broadcast_resolved(
        &state,
        owners,
        "directory",
        &key,
        if matched {
            if granted {
                "granted"
            } else {
                "denied"
            }
        } else {
            "cancelled"
        },
    );
    if !matched {
        return Err((
            StatusCode::NOT_FOUND,
            format!("no pending directory request for key: {key}"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/plan/reply：前端回填 `ProposePlan` 的审批决策。
///
/// 载荷：`{ session_id, plan, verdict, mode?, feedback? }`，`plan` 为引擎 emit 的计划文本
/// （引擎以 plan 为键等待）。将决策回填到 `WsPlanApprover` 的待审批表，解除引擎 `approve` 的 await。
/// `verdict` 取值 `approve`（批准退出 plan）/ `keep_planning`（拒绝，可附 `feedback`
/// 意见回模型修订）/ `dismissed`（关闭评审，保持 plan 等待下一条消息）。
/// 兼容旧载荷：`{approved: true}` → approve；`{approved: false, feedback?}` →
/// 有意见映射 keep_planning，无意见映射 dismissed。
/// 若 `plan` 缺失或未在等待中则返回 404。
pub async fn plan_reply(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    use ava_harness::tools::ports::{PlanDecision, PlanMode};

    let key = body
        .get("plan")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing plan".to_string()))?
        .to_string();

    let feedback = body
        .get("feedback")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let mode = match body.get("mode").and_then(|v| v.as_str()) {
        Some("auto") => Some(PlanMode::Auto),
        _ => Some(PlanMode::Interactive),
    };

    // 决策映射与 wire 终态（ApprovalResolved.outcome）同源产出。
    let (decision, decision_outcome) = match body.get("verdict").and_then(|v| v.as_str()) {
        Some("approve") => (
            PlanDecision::approved_with(mode.unwrap_or(PlanMode::Interactive)),
            "approved",
        ),
        Some("keep_planning") => (PlanDecision::rejected(feedback), "keep_planning"),
        Some("dismissed") => (PlanDecision::dismissed(), "dismissed"),
        // 旧载荷兼容：approved 布尔 → 三分支映射。
        _ => {
            let approved = body
                .get("approved")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            match (approved, feedback.as_deref()) {
                (true, _) => (
                    PlanDecision::approved_with(mode.unwrap_or(PlanMode::Interactive)),
                    "approved",
                ),
                (false, Some(fb)) if !fb.trim().is_empty() => (
                    PlanDecision::rejected(Some(fb.to_string())),
                    "keep_planning",
                ),
                _ => (PlanDecision::dismissed(), "dismissed"),
            }
        }
    };

    // 组合键回填（阶段 C）：装配侧以 `session_id + plan` 登记等待，跨会话同
    // plan 文本不再互相覆盖；错误会话的回填自然落 404。
    let scoped = ava_server::approval::scoped_interactive_key(&session_id_of(&body), &key);
    let matched = state.plan_approver.reply(&scoped, decision).await;
    // 同步移除未决计划审批（匹配与否均调用：陈旧条目随回填兜底收敛）+ 广播终态。
    let owners = state.sessions.resolve_pending_by_key(&key);
    broadcast_resolved(
        &state,
        owners,
        "plan",
        &key,
        if matched {
            decision_outcome
        } else {
            "cancelled"
        },
    );
    if !matched {
        return Err((
            StatusCode::NOT_FOUND,
            format!("no pending plan proposal for plan: {key}"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn set_grants(State(state): State<SharedState>, Json(body): Json<Value>) -> Json<Value> {
    let mut g = state
        .grants
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(clear) = body.get("clear").and_then(serde_json::Value::as_bool) {
        if clear {
            g.clear_all();
        }
    }
    if let Some(tools) = body.get("tools").and_then(|v| v.as_array()) {
        for t in tools {
            if let Some(t) = t.as_str() {
                g.allow_tool(t);
            }
        }
    }
    if let Some(commands) = body.get("commands").and_then(|v| v.as_array()) {
        for c in commands {
            if let Some(c) = c.as_str() {
                g.allow_command(c);
            }
        }
    }
    Json(json!({ "ok": true }))
}

pub async fn session_title(Json(body): Json<Value>) -> Json<Value> {
    let first = body
        .get("first_message")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let max = body
        .get("max_chars")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(60) as usize;
    Json(json!({ "title": title_from(first, max) }))
}

pub async fn ws_upgrade(
    State(state): State<SharedState>,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    let _ = state;
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"]).on_upgrade(handle_ws)
}
