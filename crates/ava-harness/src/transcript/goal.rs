//! `/goal` 持久化目标状态机（dsh goal 全对齐版）。
//!
//! 领域模型对齐 dsh `packages/goal`：
//! - **持久相位** [`GoalPhase`]（`active` / `paused` / `blocked` / `complete`）：
//!   落盘的权威状态，随 `goal_change` 事件演进。
//! - **进程本地激活** [`GoalActivation`]（`armed` / `disarmed`）：会话恢复
//!   （fork/resume）后的无人值守空烧防护，不入事件流、不参与回放。
//! - **快照** [`GoalSnapshot`]：`id` / `revision` / `objective` / `phase` /
//!   `max_goal_rounds` / `blocked_reason?`。所有变更事件携带完整快照，
//!   revision 严格 +1（乐观并发 CAS 锚点）。
//! - **轮次**：`rounds_started` 不入快照，由带 [`TranscriptSource::Goal`]
//!   来源的 user 消息派生（对齐 dsh round-driver 的 round 计数）。
//!
//! 权威事件流（v:2）：`goal_change` notice 携带两形态 payload——
//! - 快照事件 `{v:2, op, goal, ts}`（op ∈ create/edit/pause/resume/complete/block）
//! - tombstone 事件 `{v:2, op:"clear", cleared:{id,revision}, ts}`
//!
//! 严格回放（对齐 dsh fold）：迁移白名单 `pause: active→paused`、
//! `resume: {active,paused,blocked}→active` 且 `rounds < max`、
//! `complete: 非 complete→complete`、`block: active→blocked`、`edit: 不改相位`；
//! `create` 必须 revision=1、相位 active、id 未复用（允许覆盖 completed 目标
//! 开启新一轮）；轮次精确 +1（跳号即 corrupt）；clear tombstone 须匹配当前
//! `{id, revision}`。任何违规 → [`GoalError::Corrupt`]（数据损坏）或
//! [`GoalError::Denied`]（业务拒绝）。
//!
//! 资源闸门只有**轮次上限**（对齐 dsh「round cap, not resource budget」）：
//! token 等消耗策略属于独立层，不映射进 goal 生命周期。
//!
//! 迁移期（v:1 → v:2）：fold 遇旧 payload（`null` tombstone 或无 `v` 字段的
//! GoalState JSON）跳过并置 [`GoalFold::legacy_payload_seen`]，由会话层服务
//! 据此触发一次性 seed（Phase 2）。旧 GoalState 直读写 API 见 [`legacy`]。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `goal_change` 事件子类型（transcript notice 的 subtype）。
pub const GOAL_EVENT_SUBTYPE: &str = "goal_change";
/// goal_change 事件格式版本。
pub const GOAL_EVENT_VERSION: u32 = 2;
/// 单目标默认最大延续轮次（per-goal 覆盖，对齐 dsh 默认 256）。
pub const MAX_GOAL_ROUNDS_DEFAULT: u32 = 256;
/// 连续阻塞判停阈值（连续 N 轮模型自报阻塞 → blocked，防无人值守空烧）。
pub const BLOCKED_AFTER_CONSECUTIVE_ROUNDS: u32 = 3;

/// 目标 id（`goal-<毫秒>-<进程内序号>`，全局唯一且不复用）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GoalId(String);

static GOAL_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

impl GoalId {
    /// 生成新 id（时间戳 + 进程内自增序号，等价唯一性）。
    pub fn generate() -> Self {
        let n = GOAL_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(format!("goal-{}-{n:06x}", super::now_millis()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GoalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 目标引用（CAS 锚点）：`{id, revision}`，所有变更操作按此乐观并发校验。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalRef {
    pub id: GoalId,
    pub revision: u64,
}

/// 持久相位（落盘权威状态，对齐 dsh GoalPhase）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    Active,
    Paused,
    Blocked,
    Complete,
}

impl GoalPhase {
    /// 人类可读标签。
    pub fn label(&self) -> &'static str {
        match self {
            GoalPhase::Active => "Active",
            GoalPhase::Paused => "Paused",
            GoalPhase::Blocked => "Blocked",
            GoalPhase::Complete => "Complete",
        }
    }
}

/// 进程本地激活态（**不入事件流**）：fork/resume 后守卫链置 `Disarmed`
/// 暂停自动续跑，用户显式「继续目标」重新 `Armed`。跨进程重启不持久。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GoalActivation {
    #[default]
    Armed,
    Disarmed,
}

/// 阻塞原因代码（小写 kebab-case，如 `round-limit` / `model-reported`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GoalBlockCode(String);

impl GoalBlockCode {
    /// 轮次上限耗尽（round-driver 判停）。
    pub fn round_limit() -> Self {
        Self("round-limit".into())
    }

    /// 模型自报阻塞（wrap-up 汇报）。
    pub fn model_reported() -> Self {
        Self("model-reported".into())
    }

    /// 回合级错误判停（turn-error 兜底）。
    pub fn turn_error() -> Self {
        Self("turn-error".into())
    }

    /// 解析并校验 kebab-case 格式。
    pub fn parse(raw: &str) -> Result<Self, GoalRejection> {
        if Self::is_valid(raw) {
            Ok(Self(raw.into()))
        } else {
            Err(GoalRejection::BadBlockCode(raw.into()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 小写 kebab-case 校验：小写字母 / 数字 / 连字符，无边界与连续连字符。
    fn is_valid(s: &str) -> bool {
        !s.is_empty()
            && !s.starts_with('-')
            && !s.ends_with('-')
            && !s.contains("--")
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    }
}

impl fmt::Display for GoalBlockCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 阻塞原因（code + 人类可读 message）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalBlocker {
    pub code: GoalBlockCode,
    pub message: String,
}

/// 目标快照：所有变更事件携带的完整权威状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalSnapshot {
    pub id: GoalId,
    pub revision: u64,
    pub objective: String,
    pub phase: GoalPhase,
    pub max_goal_rounds: u32,
    /// 阻塞原因（仅 `blocked` 相位携带；`None` 不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<GoalBlocker>,
}

impl GoalSnapshot {
    /// 构造 create 产物快照（revision=1、active、无 blocker）。
    pub fn create(objective: impl Into<String>, max_goal_rounds: u32) -> Self {
        Self {
            id: GoalId::generate(),
            revision: 1,
            objective: objective.into(),
            phase: GoalPhase::Active,
            max_goal_rounds,
            blocked_reason: None,
        }
    }

    /// 当前引用（CAS 锚点）。
    pub fn goal_ref(&self) -> GoalRef {
        GoalRef {
            id: self.id.clone(),
            revision: self.revision,
        }
    }
}

/// 变更操作（快照事件 op）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalOp {
    Create,
    Edit,
    Pause,
    Resume,
    Complete,
    Block,
}

impl GoalOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            GoalOp::Create => "create",
            GoalOp::Edit => "edit",
            GoalOp::Pause => "pause",
            GoalOp::Resume => "resume",
            GoalOp::Complete => "complete",
            GoalOp::Block => "block",
        }
    }

    /// 线格式解析（未知 op → 拒绝）。
    pub fn from_wire(raw: &str) -> Result<Self, GoalRejection> {
        match raw {
            "create" => Ok(GoalOp::Create),
            "edit" => Ok(GoalOp::Edit),
            "pause" => Ok(GoalOp::Pause),
            "resume" => Ok(GoalOp::Resume),
            "complete" => Ok(GoalOp::Complete),
            "block" => Ok(GoalOp::Block),
            _ => Err(GoalRejection::UnknownOp(raw.into())),
        }
    }
}

/// 权威事件（内存形态；线格式见 [`GoalEventSnapshotWire`] /
/// [`GoalEventClearWire`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalEvent {
    Snapshot { op: GoalOp, goal: GoalSnapshot, ts: u64 },
    Clear { cleared: GoalRef, ts: u64 },
}

/// 快照事件线格式（v:2）：`{v:2, op, goal, ts}`。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalEventSnapshotWire {
    /// 版本号：解析前已由 `v` 分派校验，此处仅用于 `deny_unknown_fields`
    /// 白名单（缺字段即 Malformed）。
    #[allow(dead_code)]
    v: u32,
    op: String,
    goal: GoalSnapshot,
    ts: u64,
}

/// tombstone 事件线格式（v:2）：`{v:2, op:"clear", cleared, ts}`。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalEventClearWire {
    /// 见 [`GoalEventSnapshotWire::v`]。
    #[allow(dead_code)]
    v: u32,
    /// `clear` 已由前置分派校验，此处仅作 `deny_unknown_fields` 白名单。
    #[allow(dead_code)]
    op: String,
    cleared: GoalRef,
    ts: u64,
}

impl Serialize for GoalEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        match self {
            GoalEvent::Snapshot { op, goal, ts } => {
                let mut s = serializer.serialize_struct("GoalEventSnapshotWire", 4)?;
                s.serialize_field("v", &GOAL_EVENT_VERSION)?;
                s.serialize_field("op", op.as_str())?;
                s.serialize_field("goal", goal)?;
                s.serialize_field("ts", ts)?;
                s.end()
            }
            GoalEvent::Clear { cleared, ts } => {
                let mut s = serializer.serialize_struct("GoalEventClearWire", 4)?;
                s.serialize_field("v", &GOAL_EVENT_VERSION)?;
                s.serialize_field("op", "clear")?;
                s.serialize_field("cleared", cleared)?;
                s.serialize_field("ts", ts)?;
                s.end()
            }
        }
    }
}

impl GoalEvent {
    /// 提交转换 → 待落盘事件。
    fn from_transition(transition: GoalTransition, ts: u64) -> Self {
        match transition {
            GoalTransition::Snapshot { op, goal } => GoalEvent::Snapshot { op, goal, ts },
            GoalTransition::Clear { cleared } => GoalEvent::Clear { cleared, ts },
        }
    }
}

/// fold / commit 的拒绝原因（严格回放违规分类）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalRejection {
    /// notice payload 非法 JSON / 非对象。
    MalformedPayload,
    /// payload 缺必需字段。
    MissingField(&'static str),
    /// 未知 op。
    UnknownOp(String),
    /// 不支持的事件格式版本。
    UnsupportedVersion(u32),
    /// revision 不连续（CAS 失败或伪造链）。
    RevisionGap { expected: u64, found: u64 },
    /// 变更事件 id 与当前目标不符。
    IdMismatch,
    /// 违反迁移白名单（op/from/to 非法组合）。
    InvalidTransition { op: GoalOp, from: GoalPhase, to: GoalPhase },
    /// 已存在活跃目标（active/paused/blocked）时 create。
    DuplicateGoal,
    /// goal id 复用（含对已 clear/completed 目标的复用）。
    GoalIdReuse,
    /// 无目标时 clear。
    ClearWithoutGoal,
    /// clear tombstone 引用与当前目标不符。
    RefMismatch,
    /// 轮次跳号（派生轮次必须精确 +1）。
    RoundsJump { expected: u32, found: u32 },
    /// 无活跃目标时出现 goal 来源轮次消息。
    OrphanRound { goal_id: String, round: u32 },
    /// resume 时轮次已耗尽（门禁）。
    ResumeExhausted { rounds: u32, max: u32 },
    /// block code 非小写 kebab-case。
    BadBlockCode(String),
    /// blocker message 为空。
    EmptyBlockMessage,
    /// max_goal_rounds 非法（0）。
    InvalidMaxRounds,
    /// objective 为空。
    EmptyObjective,
    /// blocked_reason 与相位/op 不匹配。
    BlockerMismatch,
    /// 无目标时发生目标变更。
    MissingGoal,
}

impl fmt::Display for GoalRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GoalRejection::MalformedPayload => write!(f, "goal_change payload 非法"),
            GoalRejection::MissingField(field) => write!(f, "payload 缺字段 {field}"),
            GoalRejection::UnknownOp(op) => write!(f, "未知 op {op:?}"),
            GoalRejection::UnsupportedVersion(v) => write!(f, "不支持的事件版本 {v}"),
            GoalRejection::RevisionGap { expected, found } => {
                write!(f, "revision 不连续：期望 {expected}，实际 {found}")
            }
            GoalRejection::IdMismatch => write!(f, "变更 id 与当前目标不符"),
            GoalRejection::InvalidTransition { op, from, to } => {
                write!(f, "非法迁移 {}：{} → {}", op.as_str(), from.label(), to.label())
            }
            GoalRejection::DuplicateGoal => write!(f, "已存在活跃目标"),
            GoalRejection::GoalIdReuse => write!(f, "goal id 复用"),
            GoalRejection::ClearWithoutGoal => write!(f, "无目标时 clear"),
            GoalRejection::RefMismatch => write!(f, "tombstone 引用与当前目标不符"),
            GoalRejection::RoundsJump { expected, found } => {
                write!(f, "轮次跳号：期望 {expected}，实际 {found}")
            }
            GoalRejection::OrphanRound { goal_id, round } => {
                write!(f, "无活跃目标时的轮次消息 {goal_id}#{round}")
            }
            GoalRejection::ResumeExhausted { rounds, max } => {
                write!(f, "resume 被拒：轮次 {rounds} 已达上限 {max}")
            }
            GoalRejection::BadBlockCode(code) => write!(f, "非法 block code {code:?}"),
            GoalRejection::EmptyBlockMessage => write!(f, "block message 为空"),
            GoalRejection::InvalidMaxRounds => write!(f, "max_goal_rounds 必须大于 0"),
            GoalRejection::EmptyObjective => write!(f, "objective 为空"),
            GoalRejection::BlockerMismatch => write!(f, "blocked_reason 与相位不匹配"),
            GoalRejection::MissingGoal => write!(f, "无目标"),
        }
    }
}

/// goal 操作错误：corrupt = 事件流损坏（不可恢复）；denied = 业务拒绝（可
/// 向调用方回 4xx 语义）；io / no-session 见变体。
#[derive(Debug)]
pub enum GoalError {
    Corrupt(GoalRejection),
    Denied(GoalRejection),
    Io(std::io::Error),
    /// 工作区级 GoalStore（无会话绑定）无事件流权威，拒绝 fold/commit。
    NoSession,
}

impl fmt::Display for GoalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GoalError::Corrupt(r) => write!(f, "goal 事件流损坏：{r}"),
            GoalError::Denied(r) => write!(f, "goal 操作被拒：{r}"),
            GoalError::Io(e) => write!(f, "goal IO 错误：{e}"),
            GoalError::NoSession => write!(f, "工作区级 goal 无会话绑定，不支持事件流操作"),
        }
    }
}

impl std::error::Error for GoalError {}

impl From<std::io::Error> for GoalError {
    fn from(e: std::io::Error) -> Self {
        GoalError::Io(e)
    }
}

/// 目标事件流折叠状态（严格回放产物）。
///
/// `current` / `rounds_started` 只对本 crate 内部可变（fold / commit 推进）；
/// 外部只读访问器读取。
#[derive(Debug, Default)]
pub struct GoalFold {
    /// 当前目标快照（None = 无目标）。
    pub(crate) current: Option<GoalSnapshot>,
    /// 当前目标的已开始轮次（由 goal 来源 user 消息派生；create/clear 重置）。
    pub(crate) rounds_started: u32,
    /// 历史上出现过的 goal id（id 永不复用校验）。
    pub(crate) seen_goal_ids: HashSet<String>,
    /// 迁移期标记：事件流中出现过 v:1 旧 payload（Phase 2 服务层据此 seed）。
    pub(crate) legacy_payload_seen: bool,
    /// 迁移期标记：事件流中出现过 v:2 权威事件。
    ///
    /// seed 判据之一：只要 v:2 存在（含仅剩 tombstone 的已清除流），就永不
    /// 从 legacy 投影 seed——防止 v:1 复活已被 v:2 清除的目标。
    pub(crate) v2_event_seen: bool,
}

impl GoalFold {
    /// 当前目标快照。
    pub fn snapshot(&self) -> Option<&GoalSnapshot> {
        self.current.as_ref()
    }

    /// 当前目标引用（CAS 锚点）。
    pub fn goal_ref(&self) -> Option<GoalRef> {
        self.current.as_ref().map(GoalSnapshot::goal_ref)
    }

    /// 当前目标已开始的轮次。
    pub fn rounds_started(&self) -> u32 {
        self.rounds_started
    }

    /// 轮次是否已耗尽（rounds >= max_goal_rounds）。
    pub fn rounds_exhausted(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|g| self.rounds_started >= g.max_goal_rounds)
    }

    /// 事件流中是否出现过 v:1 旧 payload（迁移 seed 判据）。
    pub fn legacy_payload_seen(&self) -> bool {
        self.legacy_payload_seen
    }

    /// 事件流中是否出现过 v:2 权威事件（含 tombstone；seed 屏蔽判据）。
    pub fn v2_event_seen(&self) -> bool {
        self.v2_event_seen
    }
}

/// 校验事件对当前 fold 的合法性（fold 回放与 commit 前置校验共用）。
///
/// revision 链校验内置 CAS：变更产物 revision 必须 = 当前 revision + 1，
/// 并发交错写入者会因 revision gap 被拒。
pub fn check_event(fold: &GoalFold, event: &GoalEvent) -> Result<(), GoalRejection> {
    match event {
        GoalEvent::Snapshot { op, goal, .. } => check_snapshot_event(fold, *op, goal),
        GoalEvent::Clear { cleared, .. } => check_clear_event(fold, cleared),
    }
}

fn check_snapshot_event(fold: &GoalFold, op: GoalOp, goal: &GoalSnapshot) -> Result<(), GoalRejection> {
    if goal.objective.trim().is_empty() {
        return Err(GoalRejection::EmptyObjective);
    }
    if goal.max_goal_rounds == 0 {
        return Err(GoalRejection::InvalidMaxRounds);
    }
    match op {
        GoalOp::Create => {
            if let Some(cur) = &fold.current {
                if cur.phase != GoalPhase::Complete {
                    return Err(GoalRejection::DuplicateGoal);
                }
            }
            if fold.seen_goal_ids.contains(goal.id.as_str()) {
                return Err(GoalRejection::GoalIdReuse);
            }
            if goal.revision != 1 {
                return Err(GoalRejection::RevisionGap { expected: 1, found: goal.revision });
            }
            if goal.phase != GoalPhase::Active {
                return Err(GoalRejection::InvalidTransition { op, from: goal.phase, to: GoalPhase::Active });
            }
            if goal.blocked_reason.is_some() {
                return Err(GoalRejection::BlockerMismatch);
            }
            Ok(())
        }
        GoalOp::Edit => {
            let cur = current(fold)?;
            expect_next_revision(cur, goal)?;
            if goal.phase != cur.phase {
                return Err(GoalRejection::InvalidTransition { op, from: cur.phase, to: goal.phase });
            }
            if goal.blocked_reason != cur.blocked_reason {
                return Err(GoalRejection::BlockerMismatch);
            }
            Ok(())
        }
        GoalOp::Pause => {
            let cur = current(fold)?;
            expect_next_revision(cur, goal)?;
            if cur.phase != GoalPhase::Active || goal.phase != GoalPhase::Paused {
                return Err(GoalRejection::InvalidTransition { op, from: cur.phase, to: goal.phase });
            }
            if goal.blocked_reason.is_some() {
                return Err(GoalRejection::BlockerMismatch);
            }
            Ok(())
        }
        GoalOp::Resume => {
            let cur = current(fold)?;
            expect_next_revision(cur, goal)?;
            let resumable = matches!(cur.phase, GoalPhase::Active | GoalPhase::Paused | GoalPhase::Blocked);
            if goal.phase != GoalPhase::Active || !resumable {
                return Err(GoalRejection::InvalidTransition { op, from: cur.phase, to: goal.phase });
            }
            if fold.rounds_started >= goal.max_goal_rounds {
                return Err(GoalRejection::ResumeExhausted {
                    rounds: fold.rounds_started,
                    max: goal.max_goal_rounds,
                });
            }
            if goal.blocked_reason.is_some() {
                return Err(GoalRejection::BlockerMismatch);
            }
            Ok(())
        }
        GoalOp::Complete => {
            let cur = current(fold)?;
            expect_next_revision(cur, goal)?;
            if cur.phase == GoalPhase::Complete || goal.phase != GoalPhase::Complete {
                return Err(GoalRejection::InvalidTransition { op, from: cur.phase, to: goal.phase });
            }
            Ok(())
        }
        GoalOp::Block => {
            let cur = current(fold)?;
            expect_next_revision(cur, goal)?;
            if cur.phase != GoalPhase::Active || goal.phase != GoalPhase::Blocked {
                return Err(GoalRejection::InvalidTransition { op, from: cur.phase, to: goal.phase });
            }
            match &goal.blocked_reason {
                Some(blocker) => {
                    if !GoalBlockCode::is_valid(blocker.code.as_str()) {
                        return Err(GoalRejection::BadBlockCode(blocker.code.as_str().into()));
                    }
                    if blocker.message.trim().is_empty() {
                        return Err(GoalRejection::EmptyBlockMessage);
                    }
                }
                None => return Err(GoalRejection::BlockerMismatch),
            }
            Ok(())
        }
    }
}

fn current(fold: &GoalFold) -> Result<&GoalSnapshot, GoalRejection> {
    fold.current.as_ref().ok_or(GoalRejection::MissingGoal)
}

fn expect_next_revision(cur: &GoalSnapshot, goal: &GoalSnapshot) -> Result<(), GoalRejection> {
    if goal.id != cur.id {
        return Err(GoalRejection::IdMismatch);
    }
    let expected = cur.revision + 1;
    if goal.revision != expected {
        return Err(GoalRejection::RevisionGap { expected, found: goal.revision });
    }
    Ok(())
}

fn check_clear_event(fold: &GoalFold, cleared: &GoalRef) -> Result<(), GoalRejection> {
    let cur = fold.current.as_ref().ok_or(GoalRejection::ClearWithoutGoal)?;
    if cur.id != cleared.id || cur.revision != cleared.revision {
        return Err(GoalRejection::RefMismatch);
    }
    Ok(())
}

/// 应用事件到 fold（内部：先校验再推进）。
fn apply_event(fold: &mut GoalFold, event: &GoalEvent) -> Result<(), GoalRejection> {
    check_event(fold, event)?;
    match event {
        GoalEvent::Snapshot { op, goal, .. } => {
            if *op == GoalOp::Create {
                fold.rounds_started = 0;
            }
            fold.seen_goal_ids.insert(goal.id.as_str().to_string());
            fold.current = Some(goal.clone());
            Ok(())
        }
        GoalEvent::Clear { .. } => {
            fold.current = None;
            fold.rounds_started = 0;
            Ok(())
        }
    }
}

/// 应用 goal 来源轮次消息到 fold（轮次派生：精确 +1）。
fn apply_goal_round(fold: &mut GoalFold, goal_id: &str, round: u32) -> Result<(), GoalRejection> {
    let Some(goal) = &fold.current else {
        return Err(GoalRejection::OrphanRound { goal_id: goal_id.to_string(), round });
    };
    if goal.id.as_str() != goal_id {
        return Err(GoalRejection::IdMismatch);
    }
    let expected = fold.rounds_started + 1;
    if round != expected {
        return Err(GoalRejection::RoundsJump { expected, found: round });
    }
    fold.rounds_started = expected;
    Ok(())
}

/// notice payload 解析结果。
enum ParsedGoalEvent {
    V2(GoalEvent),
    /// v:1 迁移期 payload（null tombstone 或旧 GoalState JSON）：跳过。
    Legacy,
}

fn parse_goal_event_payload(payload: &str) -> Result<ParsedGoalEvent, GoalRejection> {
    let trimmed = payload.trim();
    if trimmed == "null" {
        return Ok(ParsedGoalEvent::Legacy);
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|_| GoalRejection::MalformedPayload)?;
    let Some(obj) = value.as_object() else {
        return Err(GoalRejection::MalformedPayload);
    };
    match obj.get("v").and_then(Value::as_u64) {
        None => {
            // 旧 GoalState payload（无 v / op 字段）：迁移期形态，跳过。
            if obj.contains_key("objective") {
                Ok(ParsedGoalEvent::Legacy)
            } else {
                Err(GoalRejection::MissingField("v"))
            }
        }
        Some(2) => {
            if obj.get("op").and_then(Value::as_str) == Some("clear") {
                let wire: GoalEventClearWire =
                    serde_json::from_value(value).map_err(|_| GoalRejection::MalformedPayload)?;
                Ok(ParsedGoalEvent::V2(GoalEvent::Clear { cleared: wire.cleared, ts: wire.ts }))
            } else {
                let wire: GoalEventSnapshotWire =
                    serde_json::from_value(value).map_err(|_| GoalRejection::MalformedPayload)?;
                let op = GoalOp::from_wire(&wire.op)?;
                Ok(ParsedGoalEvent::V2(GoalEvent::Snapshot { op, goal: wire.goal, ts: wire.ts }))
            }
        }
        Some(other) => Err(GoalRejection::UnsupportedVersion(other as u32)),
    }
}

/// 折叠 transcript 事件流（严格回放）。
///
/// 扫描两类输入：`goal_change` notice（事件）与带 [`TranscriptSource::Goal`]
/// 来源的 user 消息（轮次派生）。文件缺失 → 空 fold；任何坏行 / 违规 →
/// `Corrupt`。排序权威 = 文件 append 顺序（不校验 ts 单调性：多写者宿主
/// 形态下时钟回拨不可靠，append 顺序是唯一可信序）。
pub fn fold_goal_transcript(transcript_path: &Path) -> Result<GoalFold, GoalError> {
    let raw = match std::fs::read_to_string(transcript_path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(GoalFold::default()),
        Err(e) => return Err(GoalError::Io(e)),
    };
    let mut fold = GoalFold::default();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let item: crate::transcript::TranscriptItem = serde_json::from_str(trimmed)
            .map_err(|_| GoalError::Corrupt(GoalRejection::MalformedPayload))?;
        if item.item_type == "notice" && item.subtype.as_deref() == Some(GOAL_EVENT_SUBTYPE) {
            let payload = item.message.as_ref().and_then(|m| match m.content.first() {
                Some(crate::transcript::TranscriptBlock::Text { text }) => Some(text.as_str()),
                _ => None,
            });
            if let Some(payload) = payload {
                match parse_goal_event_payload(payload).map_err(GoalError::Corrupt)? {
                    ParsedGoalEvent::V2(event) => {
                        fold.v2_event_seen = true;
                        apply_event(&mut fold, &event).map_err(GoalError::Corrupt)?;
                    }
                    ParsedGoalEvent::Legacy => fold.legacy_payload_seen = true,
                }
            }
            continue;
        }
        if let Some(msg) = &item.message {
            if msg.role == crate::transcript::TranscriptRole::User {
                if let Some(crate::transcript::TranscriptSource::Goal { goal_id, round }) = &msg.source {
                    apply_goal_round(&mut fold, goal_id, *round).map_err(GoalError::Corrupt)?;
                }
            }
        }
    }
    Ok(fold)
}

/// 一次待提交的目标变更（调用方在锁外基于快照构造，锁内校验后落盘）。
///
/// 快照产物的 revision 即 CAS 声明：必须 = 提交时当前 revision + 1。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalTransition {
    Snapshot { op: GoalOp, goal: GoalSnapshot },
    Clear { cleared: GoalRef },
}

/// commit 结果。
#[derive(Debug)]
pub enum GoalCommitOutcome {
    /// 已提交并落盘。
    Applied { event: GoalEvent },
    /// 调用方判定无变化，未落盘。
    Unchanged,
}

/// 目标存储：负责 goal 状态持久化。
///
/// 会话绑定（`session_id` 提供）：transcript v:2 事件流为唯一权威（fold /
/// commit）；无会话绑定（工作区级）：`goal.json` 直读写（legacy 兼容），
/// 拒绝事件流操作（[`GoalError::NoSession`]）。
#[derive(Clone)]
pub struct GoalStore {
    /// `<data_dir>/projects/<project-dir>[/<session-id>]/goal.json`。
    ///
    /// 会话隔离：`session_id` 为 `Some` 时，goal 绑定到具体会话（同一工作空间下
    /// 多会话各自独立目标与计账，同名不互相覆盖）；为 `None` 时保持工作区级
    /// （单会话/兼容场景，goal 为工作区共享）。
    pub path: PathBuf,
    /// 会话绑定 transcript JSONL（v:2 事件流权威载体）。`None` = 无会话绑定，
    /// 退回 `goal.json` 直读写（legacy）。
    pub(crate) transcript_path: Option<PathBuf>,
}

impl GoalStore {
    /// 构造存储（复用 crate 内 `canonical_workspace_root` / `project_dir_for`，
    /// 保证与 settings 对齐）。
    ///
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::new_in`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 GoalStore::new_in(&UserPartition, ..)"
    )]
    #[allow(deprecated)]
    pub fn new(data_dir: &Path, workspace: &Path, session_id: Option<&str>) -> Self {
        Self::new_in(&super::partition::UserPartition::from_current(data_dir), workspace, session_id)
    }

    /// 显式分区构造（去进程级化目标形态）：路径由 `partition` 派生，分区归属
    /// 由调用方显式传入。
    ///
    /// `session_id` 为 `Some` 时按会话隔离（goal.json 路径含 `<session-id>/`
    /// 子目录，事件流写入同会话 transcript `<session-id>.jsonl`），为 `None`
    /// 时落盘到 `projects/<project-dir>/goal.json`（工作区级，无事件流）。
    pub fn new_in(
        partition: &super::partition::UserPartition,
        workspace: &Path,
        session_id: Option<&str>,
    ) -> Self {
        let canon = super::canonical_workspace_root(workspace);
        let project = super::project_dir_for(&canon);
        let base = partition.projects().join(project);
        let transcript_path = session_id.map(|sid| base.join(format!("{sid}.jsonl")));
        let path = match session_id {
            Some(sid) => base.join(sid).join("goal.json"),
            None => base.join("goal.json"),
        };
        Self { path, transcript_path }
    }
}

/// goal 写锁（按 goal.json 路径分桶：同 path 的写入者串行）。
pub(crate) fn goal_write_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(PoisonError::into_inner);
    map.entry(path.to_path_buf()).or_default().clone()
}

pub(crate) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// v:1 旧形态（crate 内部专用，不对外导出）：仅供 v:1 → v:2 迁移 seed
/// 解析历史 payload，以及迁移相关单测构造旧数据；生产代码（宿主层）一律
/// 只消费 v:2 快照。
#[path = "goal_legacy.rs"]
pub(crate) mod legacy;

/// v:1 → v:2 一次性迁移 seed（幂等：`legacy_payload_seen` + v:2 事件存在即跳过）。
#[path = "goal_seed.rs"]
pub(crate) mod seed;

/// 写一条 notice 行（goal 事件流的物理写入单元）。
///
/// 独立血缘锚点：`parent_uuid: None`，`is_meta: Some(false)`，ts 由 append
/// 统一打点。
pub(crate) fn append_notice_line(transcript_path: &Path, payload: &str) -> std::io::Result<()> {
    let item = crate::transcript::TranscriptItem {
        item_type: "notice".into(),
        uuid: Some(crate::transcript::next_uuid()),
        parent_uuid: None,
        message: Some(crate::transcript::TranscriptMessage {
            role: crate::transcript::TranscriptRole::Notice,
            content: vec![crate::transcript::TranscriptBlock::Text { text: payload.to_string() }],
            source: None,
        }),
        result: None,
        subtype: Some(GOAL_EVENT_SUBTYPE.into()),
        is_meta: Some(false),
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    let line = crate::transcript::item_to_line(&item)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if let Some(parent) = transcript_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(transcript_path)?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    Ok(())
}

impl GoalStore {
    /// 事件流文件路径（会话绑定才有；工作区级返回 `None`）。
    pub fn transcript_path(&self) -> Option<&Path> {
        self.transcript_path.as_deref()
    }

    /// 折叠当前事件流（会话绑定必需）。
    pub fn fold(&self) -> Result<GoalFold, GoalError> {
        fold_goal_transcript(&self.require_transcript()?)
    }

    /// 当前目标快照便捷投影（`None` = 无目标）。
    pub fn snapshot(&self) -> Result<Option<GoalSnapshot>, GoalError> {
        Ok(self.fold()?.snapshot().cloned())
    }

    /// 原子提交一次目标变更：goal 写锁内重折 → transition 构造 → 事件校验
    /// （内置 CAS / 迁移白名单）→ append。业务拒绝 → `Denied`，事件流损坏
    /// → `Corrupt`。
    pub fn commit<F>(&self, transition: F) -> Result<GoalCommitOutcome, GoalError>
    where
        F: FnOnce(&GoalFold) -> Result<Option<GoalTransition>, GoalRejection>,
    {
        let transcript_path = self.require_transcript()?;
        let lock = goal_write_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let fold = fold_goal_transcript(&transcript_path)?;
        let Some(transition) = transition(&fold).map_err(GoalError::Denied)? else {
            return Ok(GoalCommitOutcome::Unchanged);
        };
        let event = GoalEvent::from_transition(transition, now_millis());
        check_event(&fold, &event).map_err(GoalError::Denied)?;
        let payload = serde_json::to_string(&event)
            .map_err(|e| GoalError::Io(std::io::Error::other(e.to_string())))?;
        append_notice_line(&transcript_path, &payload)?;
        Ok(GoalCommitOutcome::Applied { event })
    }

    /// 会话绑定的 transcript 路径（工作区级 GoalStore → `NoSession`）。
    fn require_transcript(&self) -> Result<PathBuf, GoalError> {
        self.transcript_path.clone().ok_or(GoalError::NoSession)
    }
}

#[cfg(test)]
#[path = "goal_tests.rs"]
mod tests;
