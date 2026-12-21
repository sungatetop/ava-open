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
use std::path::{Path, PathBuf};

use ava_server::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamMember, TeamMode, WorkdirMode, generate_member_ids,
};
use ava_server::butler::attention::{AttentionStore, AutoProposal, BudgetConfig, QuietHours};
use ava_server::butler::conversation::{
    append_in as append_conversation, load_in as load_conversation,
    load_since_in as load_conversation_since,
    load_window_in_with_corrupted as load_conversation_window_with_corrupted,
    search_in as search_conversation, update_in as update_conversation, ConversationEntry,
    DEFAULT_TEAM_MAX_TURNS, TeamCardMeta,
};
use ava_server::butler::notices::load_window_in as load_notices_window;
use ava_server::butler::RosterStore;
use ava_server::sessions::{AttachmentInput, SendOutcome};

use ava_harness::transcript::{next_uuid, UserPartition};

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
    match ava_server::butler::activation::activate(&state.sessions, &state.channels, &state.agent_teams, owner)
        .await
    {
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
            card: None,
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
            card: None,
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
            identity.partition(),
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
        if let Err(err) = state
            .sessions
            .promote_steering(identity.partition(), &butler_id, &item_id)
            .await
        {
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

/// PUT /v1/butler/conversation/card 请求体（ADR-013 D1 阶段 B）：团队卡片操作。
/// `action`：`update_member` / `remove_member` / `update_team` / `confirm_start`
/// / `cancel_team`；其余字段按 action 语义部分覆盖（缺省 = 不变；卡片是单一
/// 事实源，前端编辑直接改写对话日志条目并广播）。
#[derive(Debug, serde::Deserialize)]
pub struct CardActionBody {
    /// 目标卡片条目 id（即卡片 id）。
    pub entry_id: String,
    /// 操作类型。
    pub action: String,
    /// 成员卡/团队卡名称（update 覆盖）。
    pub name: Option<String>,
    /// 成员角色（snake_case）。
    pub role: Option<String>,
    /// 成员职责背景。
    pub background: Option<String>,
    /// 成员独立模型。
    pub model: Option<String>,
    /// 团队协作主题。
    pub topic: Option<String>,
    /// 团队协作形态（snake_case）。
    pub mode: Option<String>,
    /// 团队协调模式（snake_case）。
    pub coord_mode: Option<String>,
    /// 团队最大轮数。
    pub max_turns: Option<usize>,
    /// 团队工作空间模式（snake_case）。
    pub workdir_mode: Option<String>,
}

/// 枚举字符串 → agent_team 模型枚举（非法值 400；响应错误供用户在卡片上改）。
fn parse_card_enum<T: serde::de::DeserializeOwned>(
    raw: &str,
    field: &str,
) -> Result<T, (StatusCode, String)> {
    serde_json::from_value(json!(raw.trim()))
        .map_err(|_| (StatusCode::BAD_REQUEST, format!("{field} 不合法: {raw}")))
}

/// PUT /v1/butler/conversation/card：团队卡片操作（ADR-013 D1 阶段 B）。
///
/// 卡片是单一事实源：用户在成员卡/团队卡上的编辑、移除直接改写对话日志条目；
/// `confirm_start` 以团队卡为事实源组装建团 + 启动（复用 agent-team 创建链与
/// ADR-007 互斥校验），失败落一条管家说明、卡片保持 `pending` 可重试。
pub async fn put_butler_card_action(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<CardActionBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition();
    let entry = load_conversation(partition)
        .into_iter()
        .find(|e| e.id == body.entry_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("条目 {} 不存在", body.entry_id)))?;
    match body.action.as_str() {
        "update_member" | "remove_member" => {
            let updated = card_member_action(partition, &body, entry)?;
            broadcast_conversation(&state, &updated);
            Ok(Json(json!({ "ok": true, "entry": updated })))
        }
        "update_team" | "cancel_team" => {
            let updated = card_team_action(partition, &body, entry)?;
            broadcast_conversation(&state, &updated);
            Ok(Json(json!({ "ok": true, "entry": updated })))
        }
        "confirm_start" => confirm_team_start(&state, partition, entry).await,
        other => Err((StatusCode::BAD_REQUEST, format!("未知 action: {other}"))),
    }
}

/// 成员卡操作（update_member / remove_member）：provided 字段覆盖（移除只置
/// `removed` 标记，保留条目维持日志可回看），摘要同步重建。
fn card_member_action(
    partition: &UserPartition,
    body: &CardActionBody,
    entry: ConversationEntry,
) -> Result<ConversationEntry, (StatusCode, String)> {
    if entry.kind != "team_member_card"
        || !matches!(entry.card, Some(TeamCardMeta::Member { .. }))
    {
        return Err((StatusCode::BAD_REQUEST, "该条目不是成员卡".into()));
    }
    if let Some(role) = body.role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let _: MemberRole = parse_card_enum(role, "role")?;
    }
    let removing = body.action == "remove_member";
    update_conversation(partition, &entry.id, |e| {
        let Some(TeamCardMeta::Member {
            name,
            role,
            background,
            model,
            removed,
        }) = e.card.as_mut()
        else {
            return;
        };
        if removing {
            *removed = true;
        } else {
            if let Some(v) = body.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *name = v.to_string();
            }
            if let Some(v) = body.role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *role = v.to_string();
            }
            if let Some(v) = body.background.as_deref().map(str::trim) {
                *background = (!v.is_empty()).then(|| v.to_string());
            }
            if let Some(v) = body.model.as_deref().map(str::trim) {
                *model = (!v.is_empty()).then(|| v.to_string());
            }
        }
        e.content = e.card.as_ref().map(TeamCardMeta::summary).unwrap_or_default();
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("卡片更新失败: {e}")))?
    .ok_or_else(|| (StatusCode::NOT_FOUND, format!("条目 {} 不存在", body.entry_id)))
}

/// 团队卡操作（update_team / cancel_team）：provided 字段覆盖（合法性先行
/// 校验；工作目录模式可改，工作空间路径为发卡时绑定只读字段，ADR-017 D1），
/// 或置 `cancelled`。
/// 建团生效轮数：`max_turns` 平台语义为正整数、无「无限」（agent_team create
/// 校验拒 0）——卡片缺省（None）与旧卡片的 0 统一兜底为缺省档 10（与前端
/// 建团表单一致）。
fn effective_team_max_turns(max_turns: Option<usize>) -> usize {
    max_turns.filter(|t| *t > 0).unwrap_or(DEFAULT_TEAM_MAX_TURNS)
}

/// 确认建团的归属工作区解析（ADR-017 D1）：优先团队卡发卡时绑定的路径
/// （trim 非空），缺省回退当前激活工作区，仍缺省回退主工作区（进程启动目录）。
/// 抽为纯函数供三档回退单测覆盖。
fn resolve_confirm_workspace(
    card_path: Option<&str>,
    active: Option<&Path>,
    fallback: &Path,
) -> PathBuf {
    card_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active.map(Path::to_path_buf))
        .unwrap_or_else(|| fallback.to_path_buf())
}

fn card_team_action(
    partition: &UserPartition,
    body: &CardActionBody,
    entry: ConversationEntry,
) -> Result<ConversationEntry, (StatusCode, String)> {
    if entry.kind != "team_card" || !matches!(entry.card, Some(TeamCardMeta::Team { .. })) {
        return Err((StatusCode::BAD_REQUEST, "该条目不是团队卡".into()));
    }
    if let Some(mode) = body.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let _: TeamMode = parse_card_enum(mode, "mode")?;
    }
    if let Some(coord) = body
        .coord_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _: CoordMode = parse_card_enum(coord, "coord_mode")?;
    }
    if let Some(workdir) = body
        .workdir_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // 白名单先行校验（`WorkdirMode` 的 serde 反序列化在 confirm_start 时消费
        // 该卡片值；此处提前拒绝非法值，避免建团阶段才报错）。
        if !matches!(workdir, "teams_subdir" | "workspace_root") {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("workdir_mode 不合法: {workdir}"),
            ));
        }
    }
    let cancel = body.action == "cancel_team";
    update_conversation(partition, &entry.id, |e| {
        let Some(TeamCardMeta::Team {
            name,
            topic,
            mode,
            coord_mode,
            max_turns,
            workdir_mode,
            status,
            ..
        }) = e.card.as_mut()
        else {
            return;
        };
        if cancel {
            *status = "cancelled".to_string();
        } else {
            if let Some(v) = body.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *name = v.to_string();
            }
            if let Some(v) = body.topic.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *topic = v.to_string();
            }
            if let Some(v) = body.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *mode = v.to_string();
            }
            if let Some(v) = body
                .coord_mode
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *coord_mode = Some(v.to_string());
            }
            if let Some(v) = body.max_turns {
                *max_turns = Some(v);
            }
            if let Some(v) = body
                .workdir_mode
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *workdir_mode = Some(v.to_string());
            }
        }
        e.content = e.card.as_ref().map(TeamCardMeta::summary).unwrap_or_default();
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("卡片更新失败: {e}")))?
    .ok_or_else(|| (StatusCode::NOT_FOUND, format!("条目 {} 不存在", body.entry_id)))
}

/// 落一条管家系统说明条目并广播（确认/失败原因的对话流投影；落盘失败仅告警
/// ——条目是通知性质，不阻断主流程）。
fn append_butler_notice(state: &SharedState, partition: &UserPartition, content: String) {
    let entry = ConversationEntry {
        id: next_uuid(),
        role: "butler".to_string(),
        kind: "text".to_string(),
        content,
        level: Some("L2".to_string()),
        session_id: None,
        proposal: None,
        card: None,
        ts: ava_server::utils::now_str(),
    };
    if let Err(err) = append_conversation(partition, &entry) {
        tracing::warn!(error = %err, "管家说明条目落盘失败");
    }
    broadcast_conversation(state, &entry);
}

/// `confirm_start` 主链路（ADR-013 D1 阶段 B）：以团队卡为事实源组装建团 +
/// 启动。幂等（已 `confirmed` 且带 team_id 直接返回）；建团失败落管家说明、
/// 卡片保持 `pending` 可重试；启动失败不回滚建团（团队已存在，可手动启动）。
async fn confirm_team_start(
    state: &SharedState,
    partition: &UserPartition,
    entry: ConversationEntry,
) -> Result<Json<Value>, (StatusCode, String)> {
    let Some(TeamCardMeta::Team {
        name,
        topic,
        mode,
        coord_mode,
        max_turns,
        workdir_mode,
        workspace_path,
        member_entry_ids,
        status,
        team_id,
    }) = (entry.kind == "team_card").then_some(entry.card.as_ref()).flatten()
    else {
        return Err((StatusCode::BAD_REQUEST, "该条目不是团队卡".into()));
    };
    // 幂等：重复确认（双击/重放）不重复建团。
    if status == "confirmed" {
        return Ok(Json(json!({ "ok": true, "team_id": team_id, "entry": entry })));
    }
    if status != "pending" {
        return Err((StatusCode::BAD_REQUEST, "该团队卡已取消，无法确认".into()));
    }
    let mode: TeamMode = parse_card_enum(mode, "mode")?;
    let coord_mode: Option<CoordMode> = coord_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|v| parse_card_enum::<CoordMode>(v, "coord_mode"))
        .transpose()?;

    // 成员卡过滤：removed 卡跳过（用户确认前移除的成员不进团队）；过滤后为空
    // 则无法建团。
    let entries = load_conversation(partition);
    let cards: HashMap<String, &ConversationEntry> = entries
        .iter()
        .map(|e| (e.id.clone(), e))
        .collect();
    let mut picked: Vec<(String, MemberRole, String, Option<String>, bool)> = Vec::new();
    let mut leader_assigned = false;
    for id in member_entry_ids {
        let Some(card_entry) = cards.get(id) else { continue };
        let Some(TeamCardMeta::Member {
            name,
            role,
            background,
            model,
            removed,
        }) = card_entry.card.as_ref()
        else {
            continue;
        };
        if *removed || card_entry.kind != "team_member_card" {
            continue;
        }
        let role: MemberRole = parse_card_enum(role, "role")?;
        let is_leader = coord_mode == Some(CoordMode::LeaderDriven)
            && !leader_assigned
            && role == MemberRole::Planner;
        leader_assigned |= is_leader;
        picked.push((
            name.clone(),
            role,
            background.clone().unwrap_or_default(),
            model.clone().filter(|s| !s.trim().is_empty()),
            is_leader,
        ));
    }
    if picked.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "团队卡没有可用成员（全部已移除），无法建团".into(),
        ));
    }
    // 成员 id 清洗去重（ADR-017 D2），与 REST 建团共用同一规则；空名称/纯符号
    // 名称拒绝建团（400，卡片保持 pending 可修改后重试）。
    let member_ids = generate_member_ids(picked.iter().map(|(n, ..)| n.as_str()))
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let members: Vec<TeamMember> = picked
        .into_iter()
        .zip(member_ids)
        .map(
            |((member_name, role, background, model, is_leader), member_id)| TeamMember {
                member_id,
                name: member_name,
                role,
                background,
                agent_id: None,
                model,
                is_leader,
                session_id: None,
                phase: MemberPhase::Active,
            },
        )
        .collect();
    let name = name.clone();
    let topic = topic.clone();
    let total = member_entry_ids.len();

    // 建团 + 启动：优先卡片发卡时绑定的工作区（ADR-017 D1），缺省回退当前
    // 激活工作区（旧卡与现状一致）。create 绑定卡片工作区（归属落盘与公共
    // 工作空间目录）；start/预检以真实激活工作区为回退基准（ADR-007 互斥判定
    // 对无归属记录的旧团队按激活工作区解析）。
    let active = state.active_workspace().await.map(PathBuf::from);
    let ws = resolve_confirm_workspace(
        workspace_path.as_deref(),
        active.as_deref(),
        &state.workspace_root,
    );
    let active_ws = active.unwrap_or_else(|| state.workspace_root.clone());
    // 工作目录模式取自团队卡（ADR-013 D3）：缺省/非法值回退 teams_subdir。
    let workdir_mode = workdir_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|v| serde_json::from_value::<WorkdirMode>(json!(v)).ok())
        .unwrap_or_default();
    let effective_max_turns = effective_team_max_turns(*max_turns);
    // ADR-017 D1：workspace_root 运行互斥在建团前预检——同工作空间已有存活的
    // 「工作空间根」团队时拒绝确认（错误上浮、卡片保持 pending，可停止对方
    // 团队或改用「团队子目录」模式后重试）；权威门仍在 start（拿锁快照，兜底
    // 并发窗口）。
    if let Err(err) = state.agent_teams.ensure_workspace_root_available(
        partition,
        active_ws.as_path(),
        &ws,
        workdir_mode,
    ) {
        append_butler_notice(state, partition, format!("团队《{name}》无法创建：{err}"));
        return Ok(Json(json!({ "ok": false, "error": err })));
    }
    let team = match state.agent_teams.create(
        partition,
        &ws,
        name.clone(),
        topic,
        mode,
        coord_mode.unwrap_or(CoordMode::Flat),
        members.clone(),
        effective_max_turns,
        workdir_mode,
    ) {
        Ok(team) => team,
        Err(err) => {
            append_butler_notice(
                state,
                partition,
                format!("团队《{name}》创建失败：{err}。团队卡保持待确认，可调整成员或设置后重试。"),
            );
            return Ok(Json(json!({ "ok": false, "error": err })));
        }
    };
    let start_result = state
        .agent_teams
        .start(partition, active_ws.as_path(), &team.team_id, None)
        .await;
    // 建团已成功：卡片确认回填（team_id）+ 广播；启动失败不回滚（团队已在
    // 列表中，可手动启动）。
    let confirmed = update_conversation(partition, &entry.id, |e| {
        if let Some(TeamCardMeta::Team { status, team_id, .. }) = e.card.as_mut() {
            *status = "confirmed".to_string();
            *team_id = Some(team.team_id.clone());
        }
        e.content = e.card.as_ref().map(TeamCardMeta::summary).unwrap_or_default();
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("卡片更新失败: {e}")))?;
    if let Some(confirmed) = &confirmed {
        broadcast_conversation(state, confirmed);
    }
    match &start_result {
        Ok(()) => {
            append_butler_notice(
                state,
                partition,
                format!("团队《{name}》已创建并开始运行（{}/{} 位成员）。", members.len(), total),
            );
        }
        Err(err) => {
            append_butler_notice(
                state,
                partition,
                format!("团队《{name}》已创建，但启动失败：{err}。可在团队列表中手动启动。"),
            );
        }
    }
    Ok(Json(json!({
        "ok": true,
        "team_id": team.team_id,
        "start_error": start_result.as_ref().err(),
        "entry": confirmed,
    })))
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
