//! butler 平台路由（设计 §5.5 / §5.10）：注意力预算设置 + 对话日志。
//!
//! - `GET /v1/butler/settings`：设置 + 运行状态（今日计数 / 素材池），
//!   悬浮窗设置面板与晨报展示用；
//! - `PUT /v1/butler/settings`：更新设置（kill_switch / quiet_hours /
//!   daily_budget），仅覆盖设置字段——运行状态（date/count/morning_pool）
//!   原样保留；
//! - `GET /v1/butler/conversation`：对话日志尾部窗口（表达与执行分离——只含
//!   双方发言，agent loop 循环消息不在其中），对话窗唯一消息源；支持
//!   `offset`/`limit` 分页（「加载更早消息」）；
//! - `GET /v1/butler/conversation/search`：聊天记录关键词检索；
//! - `POST /v1/butler/conversation`：用户向总管家发言——落对话日志 + 广播
//!   `butler_conversation` 事件 + 转发进但ler会话 agent loop。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use std::collections::HashMap;

use ava_server::butler::attention::{AttentionStore, AutoProposal, BudgetConfig, QuietHours};
use ava_server::butler::conversation::{
    append_in as append_conversation, load_since_in as load_conversation_since,
    load_window_in_with_corrupted as load_conversation_window_with_corrupted, search_in as search_conversation,
    ConversationEntry,
};
use ava_server::butler::notices::load_window_in as load_notices_window;
use ava_server::butler::RosterStore;
use ava_server::sessions::{AttachmentInput, SendOutcome};

use ava_harness::transcript::next_uuid;

use crate::SharedState;
use ava_server::middleware::Identity;

/// 尾部窗口缺省大小（对话流首屏与「加载更早消息」每页条数）。
const CONVERSATION_PAGE: usize = 200;

/// GET /v1/butler/conversation：对话日志尾部窗口（时间正序）。
/// query：`offset`（从末尾往前跳过的已见条数，缺省 0）、`limit`（窗口大小，
/// 1-500，缺省 200）、`since_ts`（可选，毫秒字符串：给了则返回 `ts > since_ts`
/// 的增量条目，忽略 offset，用于断连重连后的精确对账）。返回 `{entries, has_more}`。
pub async fn get_butler_conversation(
    State(state): State<SharedState>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<Value> {
    let offset = params
        .get("offset")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(1, 500))
        .unwrap_or(CONVERSATION_PAGE);
    let partition = state.seat.partition_or_public(&state.data_dir);
    if let Some(since) = params.get("since_ts").and_then(|v| v.parse::<u64>().ok()) {
        let entries = load_conversation_since(&partition, since, limit);
        return Json(json!({ "entries": entries, "has_more": false }));
    }
    let (entries, has_more, corrupted) =
        load_conversation_window_with_corrupted(&partition, offset, limit);
    // 损坏行计数透出（UX 评审 P2-4）：前端历史区顶部提示「N 条记录损坏已跳过」。
    Json(json!({ "entries": entries, "has_more": has_more, "corrupted": corrupted }))
}

/// GET /v1/butler/conversation/search：聊天记录关键词检索（大小写不敏感子串
/// 匹配，时间正序返回最近 `limit` 条命中）。query：`q`（必填）、`limit`
/// （1-500，缺省 100）。返回 `{entries, total}`。
pub async fn search_butler_conversation(
    State(state): State<SharedState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let q = params.get("q").map(|s| s.trim()).unwrap_or("");
    if q.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "q 不能为空".to_string()));
    }
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(1, 500))
        .unwrap_or(100);
    let partition = state.seat.partition_or_public(&state.data_dir);
    let (entries, total) = search_conversation(&partition, q, limit);
    Ok(Json(json!({ "entries": entries, "total": total })))
}

/// POST /v1/butler/activate：手动重试 butler 装配（UX 评审 P0-1②）。
/// 激活失败（典型：尚未配置默认模型）后，前端状态条提供「重试」入口。
/// 幂等——已装配直接返回成功；失败原因在响应体与座位状态（发现端点/事件）
/// 双通道透出，HTTP 层不报错以便前端直接展示。
pub async fn post_butler_activate(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Json<Value>, (StatusCode, String)> {
    let Some(owner) = state.seat.current() else {
        return Err((StatusCode::CONFLICT, "座位未绑定，无法激活管家".into()));
    };
    if owner.uid() != identity.uid() {
        return Err((StatusCode::FORBIDDEN, "座位归属与当前登录用户不一致".into()));
    }
    match ava_server::butler::activation::activate(&state.sessions, &state.channels, owner).await {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(error) => Ok(Json(json!({ "ok": false, "error": error }))),
    }
}

/// GET /v1/butler/notices：信箱历史尾部窗口（时间正序；落盘的聚合摘要等
/// 系统通报，跨重启可回看）。query：`offset`/`limit` 语义同对话日志端点。
/// 返回 `{entries, has_more}`。
pub async fn get_butler_notices(
    State(state): State<SharedState>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<Value> {
    let offset = params
        .get("offset")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(1, 500))
        .unwrap_or(CONVERSATION_PAGE);
    let partition = state.seat.partition_or_public(&state.data_dir);
    let (entries, has_more) = load_notices_window(&partition, offset, limit);
    Json(json!({ "entries": entries, "has_more": has_more }))
}

/// POST /v1/butler/conversation：用户发言（`{"content": "...", "attachments": [...]}`）。
///
/// 附件由前端经 `/v1/uploads` 落盘后随消息提交（`[{name, path, type}]`）：每个
/// 附件额外落一条 IM 形态条目（`kind` = image / video / file，`content` 为落盘
/// 路径），用户消息与附件在对话流里各自成条；`content` 为空时仅发附件（纯媒体
/// 消息）。落对话日志 → 广播 `butler_conversation` → 转发但ler会话运行（附件
/// 随消息进入模型上下文：图片内联、文档引用化，管家可用 ReadFile 读取分析后
/// 再决定派发）；响应回带落盘条目列表（发送端即时回显，事件订阅按 id 去重）。
pub async fn post_butler_conversation(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let attachments: Vec<AttachmentInput> = match body.get("attachments") {
        Some(value) => serde_json::from_value(value.clone()).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                format!("attachments 格式错误: {e}"),
            )
        })?,
        None => Vec::new(),
    };
    if content.is_empty() && attachments.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "content 与 attachments 不能同时为空".to_string(),
        ));
    }
    let Some(butler_id) = state.sessions.find_session_id_by_type(
        identity.partition(),
        ava_server::butler::BUTLER_SESSION_TYPE,
    ) else {
        return Err((StatusCode::CONFLICT, "总管家尚未就绪".to_string()));
    };

    // 落盘条目：正文一条（有正文时）+ 每个附件一条 IM 形态条目。
    let mut entries: Vec<ConversationEntry> = Vec::new();
    if !content.is_empty() {
        entries.push(ConversationEntry {
            id: next_uuid(),
            role: "user".to_string(),
            kind: "text".to_string(),
            content: content.clone(),
            level: None,
            session_id: None,
            proposal: None,
            ts: ava_server::utils::now_str(),
        });
    }
    for att in &attachments {
        entries.push(ConversationEntry {
            id: next_uuid(),
            role: "user".to_string(),
            kind: attachment_kind(&att.r#type).to_string(),
            content: att.path.clone(),
            level: None,
            session_id: None,
            proposal: None,
            ts: ava_server::utils::now_str(),
        });
    }
    for entry in &entries {
        append_conversation(identity.partition(), entry).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("对话日志写入失败: {e}"),
            )
        })?;
        broadcast_conversation(&state, entry);
    }

    // 管家侧语义：对话界面已在上面即时落盘（用户看得见自己的话），而 agent
    // loop 侧运行中一律排队——再默认把排队条目提升为**插话**，在下一次模型
    // 调用前注入，使「运行中补充一句」能真正影响进行中的回合（S3 决策）。
    // 提升失败（回合恰好结束 / 已被注入）不算错误：消息仍在队列中，轮边界
    // 照常消费，不会丢失。
    let outcome = state
        .sessions
        .send(
            &butler_id,
            content,
            /*model*/ None,
            /*reasoning_effort*/ None,
            /*directive*/ None,
            attachments,
            /*mentions*/ vec![],
            /*context*/ None,
            /*force*/ false,
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let SendOutcome::Queued { item_id } = outcome {
        if let Err(err) = state.sessions.promote_steering(&butler_id, &item_id).await {
            tracing::warn!(error = %err, item = %item_id, "管家插话提升失败，保留下一轮排队");
        }
    }
    serde_json::to_value(json!({ "entries": entries }))
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("条目序列化失败: {e}"),
            )
        })
}

/// 附件 MIME → 对话日志条目形态（IM 式气泡：图片 / 视频 / 文件卡片）。
fn attachment_kind(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("video/") {
        "video"
    } else {
        "file"
    }
}

/// 广播 `butler_conversation` 事件（对话日志追加的实时投影；无订阅者或
/// 但ler 未装配时静默跳过——日志本体是对话窗唯一权威，事件只是增量提醒）。
fn broadcast_conversation(state: &SharedState, entry: &ConversationEntry) {
    if let Some(deps) = state.sessions.butler_deps() {
        let payload = json!({ "type": "butler_conversation", "entry": entry });
        if let Err(err) = deps.notifier.event_sender().send(payload) {
            tracing::debug!(error = %err, "butler_conversation 无订阅者，丢弃");
        }
    }
}

/// GET /v1/butler/roster：管家工作台的台账投影（只读）。
///
/// 返回 worker 指针/摘要（status/title/workspace/digest/fail_reason）与 L4 升级
/// 队列。**运行时状态真值不在这里**：worker 是否正在跑以
/// `GET /v1/sessions/running` 为准，台账只是 butler 的缓存投影（D4），因此前端
/// 需要把两者合并后展示（running 覆盖 status，保证重启/漏账时不失真）。
pub async fn get_butler_roster(State(state): State<SharedState>) -> Json<Value> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    let store = RosterStore::new_in(&partition);
    match store.load() {
        Ok(roster) => Json(json!({
            "revision": roster.revision,
            "workers": roster.workers,
            "escalations": roster.escalations,
        })),
        // 台账缺失/损坏不应让工作台整体失败：返回空投影，前端按运行态兜底。
        Err(err) => {
            tracing::warn!(error = %err, "roster 读取失败，工作台退回空投影");
            Json(json!({ "revision": 0, "workers": [], "escalations": [] }))
        }
    }
}

/// GET /v1/butler/settings：注意力设置 + 运行状态（含成本预算与当日消耗）。
pub async fn get_butler_settings(State(state): State<SharedState>) -> Json<Value> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    let store = AttentionStore::new_in(&partition);
    let s = store.load();
    Json(json!({
        "kill_switch": s.kill_switch,
        "quiet_hours": s.quiet_hours,
        "morning_pool": s.morning_pool,
        "budget": s.budget,
        "spend": s.spend,
        "auto_proposal": s.auto_proposal,
    }))
}

/// PUT /v1/butler/settings：更新注意力设置。
/// body：`{"kill_switch": bool, "quiet_hours": {"start":"HH:MM","end":"HH:MM"} | null,
/// "budget": {...}}`，字段均可选；未知字段忽略。
/// `budget` 整体替换（缺省字段取缺省档）；`spend` / `morning_pool` 只读不接受
/// 写入（运行态）。
pub async fn put_butler_settings(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kill_switch = body.get("kill_switch").and_then(Value::as_bool);
    let quiet_hours = match body.get("quiet_hours") {
        None | Some(Value::Null) => Some(None),
        Some(v) => {
            let qh: QuietHours = serde_json::from_value(v.clone())
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("quiet_hours 无效: {e}")))?;
            validate_hhmm(&qh.start)?;
            validate_hhmm(&qh.end)?;
            Some(Some(qh))
        }
    };
    let budget = match body.get("budget") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_budget(v)?),
    };
    // 一次性授权（A3-3 §4.5）：`null` = 显式关闭（清空），缺省字段 = 不改。
    let auto_proposal = match body.get("auto_proposal") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(
            serde_json::from_value::<AutoProposal>(v.clone())
                .map_err(|e| (StatusCode::BAD_REQUEST, format!("auto_proposal 无效: {e}")))?,
        )),
    };

    let partition = state.seat.partition_or_public(&state.data_dir);
    let store = AttentionStore::new_in(&partition);
    let s = store
        .mutate(|s| {
            if let Some(kill) = kill_switch {
                s.kill_switch = kill;
            }
            if let Some(qh) = quiet_hours {
                s.quiet_hours = qh;
            }
            if let Some(cost) = &budget {
                s.budget = cost.clone();
            }
            if let Some(auto) = &auto_proposal {
                s.auto_proposal = auto.clone();
            }
            Ok(())
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if kill_switch == Some(true) {
        tracing::info!("butler kill switch 已开启：自主信件/心跳/审批代理全部静默");
    }
    Ok(Json(json!({
        "kill_switch": s.kill_switch,
        "quiet_hours": s.quiet_hours,
        "morning_pool": s.morning_pool,
        "budget": s.budget,
        "spend": s.spend,
        "auto_proposal": s.auto_proposal,
    })))
}

/// 成本预算校验（A3-2 §2.4）：非负由字段类型（u32/u64）保证；软阈值不得高于
/// 硬阈值（硬阈值 `0` = 该维度不限，允许软阈值独立生效）；派发上限 ≤200
/// （防止配置层面把预算彻底架空）。
fn parse_budget(v: &Value) -> Result<BudgetConfig, (StatusCode, String)> {
    let budget: BudgetConfig = serde_json::from_value(v.clone())
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("budget 无效: {e}")))?;
    let bad = |msg: &str| Err((StatusCode::BAD_REQUEST, msg.to_string()));
    if budget.max_dispatches_per_day > 200 {
        return bad("max_dispatches_per_day 须 ≤200（0=不限）");
    }
    if budget.hard_cost_cents != 0 && budget.soft_cost_cents > budget.hard_cost_cents {
        return bad("soft_cost_cents 不得大于 hard_cost_cents");
    }
    if budget.hard_minutes != 0 && budget.soft_minutes > budget.hard_minutes {
        return bad("soft_minutes 不得大于 hard_minutes");
    }
    Ok(budget)
}

/// `HH:MM` 格式校验（静默时段存入前验证）：格式合法且 hh≤23、mm≤59。
fn validate_hhmm(s: &str) -> Result<(), (StatusCode, String)> {
    let malformed = |reason: &str| {
        Err((
            StatusCode::BAD_REQUEST,
            format!("时间须为 HH:MM 格式（{reason}）: {s:?}"),
        ))
    };
    let bytes = s.as_bytes();
    if s.len() != 5 || bytes[2] != b':' || !s.is_ascii() {
        return malformed("须为 5 字符 d1d2:d3d4");
    }
    let (hh, mm) = (s[..2].parse::<u8>(), s[3..].parse::<u8>());
    match (hh, mm) {
        (Ok(h), Ok(m)) if h <= 23 && m <= 59 => Ok(()),
        (Ok(h), _) if h > 23 => malformed("小时 ≤23"),
        _ => malformed("分钟 ≤59"),
    }
}

#[cfg(test)]
#[path = "butler_tests.rs"]
mod tests;
