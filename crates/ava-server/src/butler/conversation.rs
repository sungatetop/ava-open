//! `conversation` — 但ler 对话日志（表达与执行分离的存储层，§5.5）。
//!
//! 用户与总管家的对话是一个**独立的消息日志**（定位如微信聊天记录）：只存
//! 双方发言——用户发送的消息、但ler 经 `send_message_to_user` 对用户说的话。但ler
//! 自身的 agent loop 循环消息（思考、派发、内部工具调用）留在会话 transcript
//! 里独立存储，对用户不可见；对话窗只读本日志，不做消息过滤。
//!
//! 存储：append-only 单文件，每行一个条目（半行损坏静默跳过）。登录态落
//! 用户分区 `users/<uid>/butler/conversation.jsonl`（分区由调用方显式传入
//! `UserPartition`，与 roster/attention 同一收口形态；旧机器级文件首次读取/
//! 写入时幂等搬迁，UX 报告 10.5），未登录回退机器级
//! `<AVA_HOME>/butler/conversation.jsonl`。
//! 但ler 会话全局唯一且对话量小，单文件足够；不设 GC。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use ava_harness::transcript::UserPartition;

use super::BUTLER_DIR;

/// 对话日志文件名（登录态 `users/<uid>/butler/conversation.jsonl`，未登录
/// 机器级 `<AVA_HOME>/butler/conversation.jsonl`）。
pub const CONVERSATION_FILE: &str = "conversation.jsonl";

/// 团队卡最大轮数缺省档（平台语义：`max_turns` 为正整数、无「无限」——
/// `agent_team::service::create` 校验拒 0；缺省 10 与前端建团表单一致）。
pub const DEFAULT_TEAM_MAX_TURNS: usize = 10;

/// 对话日志条目：一方发言。`role` 为 `user`（用户发言，仅 content）或
/// `butler`（管家发言，kind/level/session_id 携带消息上下文）。
///
/// 消息形态对齐 IM（微信/钉钉）：`kind` 决定 `content` 的解释方式——text 为
/// 文本正文；file/image/video 为本地文件绝对路径，前端渲染对应形态的气泡
/// （文件卡片 / 图片预览 / 视频播放器）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationEntry {
    /// 条目 id（uuid，去重与事件对齐用）。
    pub id: String,
    /// 发言方：`"user"` | `"butler"`。
    pub role: String,
    /// 消息类型：`text`（默认）| `file` | `image` | `video`。
    #[serde(default)]
    pub kind: String,
    /// 正文（text=文本；file/image/video=本地文件绝对路径）。
    pub content: String,
    /// 注意力级别 L1-L4（仅 butler）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// 关联 worker 会话 id（仅 butler，可跳转）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 提案元信息（A3-3 机会提案；仅提案类 butler 发言携带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalMeta>,
    /// 结构化卡片（ADR-013 D1 阶段 B 组队：成员卡/团队卡；仅卡片类发言携带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<TeamCardMeta>,
    /// 发言时间（ISO 风格字符串）。
    pub ts: String,
}

/// 提案元信息（A3-3 §4.4）：收益与成本各一句话，随对话日志落盘可审计。
/// 前端可不展示（功能不依赖它，`suggestion` 按钮仍是一键转委派入口）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalMeta {
    /// 为什么值得做（收益）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benefit: Option<String>,
    /// 预计耗时/费用量级/影响面（成本）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
}

/// 团队卡片元信息（ADR-013 D1 阶段 B）：成员卡（拟建团队成员，用户可编辑/
/// 移除）或团队卡（成员就位后的汇总卡，用户确认后服务端建团）。卡片即条目
/// ——卡片 id = 条目 id，工具结果返回 entry.id 作 card_id 供后续更新/引用；
/// `card_type` tag 区分变体（TS 侧镜像同名字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "card_type", rename_all = "snake_case")]
pub enum TeamCardMeta {
    /// 成员卡：拟建团队的一名成员（`removed` 只做标记不删条目，日志可回看）。
    Member {
        /// 成员名。
        name: String,
        /// 团队角色（snake_case：planner/worker/moderator/participant/observer）。
        role: String,
        /// 职责/专长（一两句，可空缺）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<String>,
        /// 独立模型（缺省跟随默认模型）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// 用户移除标记（confirm_start 时已移除的成员不进团队）。
        #[serde(default)]
        removed: bool,
    },
    /// 团队卡：汇总 + 确认入口（`pending` → 用户确认 → `confirmed`/`cancelled`）。
    Team {
        /// 团队名。
        name: String,
        /// 协作主题一句话。
        topic: String,
        /// 协作形态（snake_case：brainstorm/debate/socratic/meeting/collaboration）。
        mode: String,
        /// 协调模式（缺省 flat）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coord_mode: Option<String>,
        /// 最大讨论轮数（缺省服务端档）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_turns: Option<usize>,
        /// 工作空间模式（缺省 teams_subdir）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workdir_mode: Option<String>,
        /// 发卡时绑定的工作区路径（ADR-017 D1：卡片只读，update_team 不可改；
        /// 旧卡无字段按 None 兼容，确认时回退当前激活工作区）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_path: Option<String>,
        /// 成员卡条目 id 列表（confirm_start 以此组装成员）。
        member_entry_ids: Vec<String>,
        /// 卡片状态：`pending` / `confirmed` / `cancelled`。
        status: String,
        /// 建团成功后回填的团队 id（confirmed）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team_id: Option<String>,
    },
}

impl TeamCardMeta {
    /// 对话流摘要正文（content 重建用）：raw 枚举值不本地化，前端按 snake_case
    /// 自行映射展示名。
    pub fn summary(&self) -> String {
        match self {
            TeamCardMeta::Member {
                name, role, model, ..
            } => match model {
                Some(model) => format!("成员卡：{name} · {role} · 模型 {model}"),
                None => format!("成员卡：{name} · {role}"),
            },
            TeamCardMeta::Team {
                name,
                mode,
                member_entry_ids,
                status,
                ..
            } => format!(
                "团队卡：《{name}》 · {mode} · {} 位成员 · {status}",
                member_entry_ids.len()
            ),
        }
    }
}

/// 进程内追加写锁（send_message_to_user 工具与路由端点并发写同一文件）。
static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// 解析对话日志路径（显式分区）：生效路径落 `<partition.root()>/butler/`，
/// 旧机器级路径仅在两者不同时作为一次性搬迁来源。
fn resolve_paths_in(partition: &UserPartition) -> (PathBuf, Option<PathBuf>) {
    let path = partition.root().join(BUTLER_DIR).join(CONVERSATION_FILE);
    let machine = partition
        .data_dir()
        .join(BUTLER_DIR)
        .join(CONVERSATION_FILE);
    let legacy = (machine != path).then_some(machine);
    (path, legacy)
}

/// 旧机器级 conversation.jsonl 幂等搬迁进用户分区（复制式，保留旧文件——
/// 不与运行中写句柄竞争，Windows rename 会 EBUSY）。append-only 日志整文件
/// 字节复制即可（load 侧本就静默跳过损坏行）；搬迁失败仅告警，读取回退空。
fn migrate_legacy(legacy: &Path, path: &Path) {
    if path.exists() || !legacy.exists() {
        return; // 已有新文件或无旧机器级对话均无需迁移（幂等空态）
    }
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    match fs::read(legacy).and_then(|raw| fs::write(path, raw)) {
        Ok(()) => tracing::info!(
            from = %legacy.display(),
            to = %path.display(),
            "旧机器级 conversation.jsonl 已搬迁进用户分区"
        ),
        Err(err) => tracing::warn!(
            error = %err,
            from = %legacy.display(),
            "旧机器级 conversation.jsonl 搬迁失败，本次读取回退空"
        ),
    }
}

/// 追加一条发言到日志（显式座位分区；先幂等搬迁旧机器级历史）。
pub fn append_in(partition: &UserPartition, entry: &ConversationEntry) -> io::Result<()> {
    let line = serde_json::to_string(entry)
        .map_err(|e| io::Error::other(format!("conversation entry 序列化失败: {e}")))?;
    let _guard = APPEND_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (path, legacy) = resolve_paths_in(partition);
    if let Some(legacy) = legacy {
        migrate_legacy(&legacy, &path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{line}")
}

/// 读取全部对话条目（按时间正序；损坏行静默跳过，文件缺失返回空）。
pub fn load_in(partition: &UserPartition) -> Vec<ConversationEntry> {
    load_in_with_corrupted(partition).0
}

/// 同 [`load_in`]，并返回跳过的损坏行数（UX 评审 P2-4：历史区顶部提示
/// 「日志尾部 N 条记录损坏已跳过」，不再无声吞掉）。
pub fn load_in_with_corrupted(partition: &UserPartition) -> (Vec<ConversationEntry>, usize) {
    let (path, legacy) = resolve_paths_in(partition);
    if let Some(legacy) = legacy {
        // 搬迁与 append 同锁串行，避免迁移写与新发言追加交错。
        let _guard = APPEND_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        migrate_legacy(&legacy, &path);
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return (Vec::new(), 0);
    };
    let mut entries = Vec::new();
    let mut corrupted = 0usize;
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<ConversationEntry>(line) {
            Ok(entry) => entries.push(entry),
            Err(_) => corrupted += 1,
        }
    }
    (entries, corrupted)
}

/// 尾部窗口读取（对话流「加载更早消息」分页）：`offset` = 从末尾往前跳过的
/// 已见条数，`limit` = 窗口大小。返回正序窗口与「是否还有更早条目」
/// （`has_more`）。append-only 日志行序即时间序，无需按 ts 游标。
pub fn load_window_in(
    partition: &UserPartition,
    offset: usize,
    limit: usize,
) -> (Vec<ConversationEntry>, bool) {
    let (all, _) = load_in_with_corrupted(partition);
    let end = all.len().saturating_sub(offset);
    let start = end.saturating_sub(limit);
    (all[start..end].to_vec(), start > 0)
}

/// 尾部窗口读取 + 损坏行计数（对话流首屏用；`corrupted` 为全日志损坏行数，
/// 前端在历史区顶部展示一次性提示——UX 评审 P2-4）。
pub fn load_window_in_with_corrupted(
    partition: &UserPartition,
    offset: usize,
    limit: usize,
) -> (Vec<ConversationEntry>, bool, usize) {
    let (all, corrupted) = load_in_with_corrupted(partition);
    let end = all.len().saturating_sub(offset);
    let start = end.saturating_sub(limit);
    (all[start..end].to_vec(), start > 0, corrupted)
}

/// 增量读取（断连重连后的精确对账）：返回 `ts > since_ts` 的全部条目，时间
/// 正序，最多 `limit` 条。`ts` 为毫秒字符串，按 `u64` 解析比较；无法解析的
/// 条目不计入（避免把损坏行当作新消息）。append-only 日志顺序扫描，成本与
/// `load_window` 同级。
pub fn load_since_in(
    partition: &UserPartition,
    since_ts: u64,
    limit: usize,
) -> Vec<ConversationEntry> {
    let mut hits: Vec<ConversationEntry> = load_in(partition)
        .into_iter()
        .filter(|e| e.ts.parse::<u64>().is_ok_and(|ts| ts > since_ts))
        .collect();
    if hits.len() > limit {
        hits = hits.split_off(hits.len() - limit);
    }
    hits
}

/// 关键词检索（聊天记录搜索）：大小写不敏感子串匹配 `content`，时间正序；
/// 返回最近 `limit` 条命中与命中总数。
pub fn search_in(
    partition: &UserPartition,
    query: &str,
    limit: usize,
) -> (Vec<ConversationEntry>, usize) {
    let q = query.trim().to_lowercase();
    let hits: Vec<ConversationEntry> = load_in(partition)
        .into_iter()
        .filter(|e| e.content.to_lowercase().contains(&q))
        .collect();
    let total = hits.len();
    let start = total.saturating_sub(limit);
    (hits[start..].to_vec(), total)
}

/// 原位更新一条对话条目（卡片编辑）：读改写整文件，命中第一条 `id` 匹配的
/// 条目应用 `f` 后重写；损坏行原样保留。返回更新后的条目（未命中/文件缺失
/// 返回 `None`）。行数不变，仅命中行被重写——append-only 形态不破坏。
pub fn update_in(
    partition: &UserPartition,
    entry_id: &str,
    mut f: impl FnMut(&mut ConversationEntry),
) -> io::Result<Option<ConversationEntry>> {
    let _guard = APPEND_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (path, legacy) = resolve_paths_in(partition);
    if let Some(legacy) = legacy {
        migrate_legacy(&legacy, &path);
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    let mut updated: Option<ConversationEntry> = None;
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let parsed = if updated.is_none() {
            serde_json::from_str::<ConversationEntry>(line).ok()
        } else {
            None
        };
        match parsed.filter(|e| e.id == entry_id) {
            Some(mut entry) => {
                f(&mut entry);
                lines.push(serde_json::to_string(&entry).map_err(|e| {
                    io::Error::other(format!("conversation entry 序列化失败: {e}"))
                })?);
                updated = Some(entry);
            }
            None => lines.push(line.to_string()),
        }
    }
    if updated.is_some() {
        fs::write(&path, lines.join("\n") + "\n")?;
    }
    Ok(updated)
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
