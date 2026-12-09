//! `/goal` 持久化目标状态机。
//!
//! 状态持久化双轨（阶段 D 事件化）：会话绑定 goal（`session_id` 提供）以
//! transcript 事件流为唯一权威——每次状态迁移 append 一条 `goal_change`
//! notice（payload 为 GoalState JSON，`null` = cleared tombstone），状态读取
//! 为事件流 last-write-wins 投影，旧 `goal.json` 仅作迁移期 seed 源（空流时
//! seed 一次，之后只读事件）；无会话绑定（工作区级 goal）保持 `goal.json`
//! 直读写兼容行为。状态机支持：
//! - `active` ⇄ `paused`（pause/resume）
//! - `active` → `max_turns`（轮次达上限）
//! - `max_turns` / `disarmed` → `active`（continue 重置计数）
//! - `active` → `disarmed`（会话恢复后自动续跑暂停，用户显式 continue 复活）
//! - `active` → `budget_limited`（token 达预算）
//! - `active` → `blocked`（连续 3 次相同阻塞）
//! - 任意 → `complete`
//!
//! 本模块是 Goal 状态机的**唯一权威**实现，下沉到会话层子模块；`ava-cli` /
//! `ava-server` 等会话级 crate 统一经本模块复用。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 连续阻塞阈值。
pub const BLOCKED_CONSECUTIVE_THRESHOLD: u32 = 3;
/// 最大延续轮次。
pub const MAX_GOAL_TURNS: u32 = 150;

/// 目标状态（对齐 dsh/codex 的 goal 状态机：持久相 + 预算/轮次两个资源闸门）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    BudgetLimited,
    MaxTurns,
    /// 会话恢复（fork/resume）后自动续跑暂停（阶段 D，无人值守空烧防护）：
    /// 守卫链按非 Active 跳过续跑与计账，用户显式 `continue` 复活。
    Disarmed,
    Complete,
}

impl GoalStatus {
    /// 人类可读标签。
    pub fn label(&self) -> &'static str {
        match self {
            GoalStatus::Active => "Active",
            GoalStatus::Paused => "Paused",
            GoalStatus::Blocked => "Blocked",
            GoalStatus::BudgetLimited => "Budget Limited",
            GoalStatus::MaxTurns => "Max Turns Reached",
            GoalStatus::Disarmed => "Disarmed",
            GoalStatus::Complete => "Complete",
        }
    }
}

/// 持久化目标状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalState {
    pub objective: String,
    pub status: GoalStatus,
    #[serde(default)]
    pub token_budget: Option<u64>,
    #[serde(default)]
    pub tokens_used: u64,
    #[serde(default)]
    pub start_time_ms: u64,
    #[serde(default)]
    pub paused_at_ms: Option<u64>,
    #[serde(default)]
    pub accumulated_active_ms: u64,
    #[serde(default)]
    pub blocked_attempts: u32,
    #[serde(default)]
    pub last_block_reason: Option<String>,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub turns_executed: u32,
}

impl GoalState {
    /// 新建目标。
    pub fn new(objective: String, token_budget: Option<u64>) -> Self {
        let now = now_millis();
        let budget = token_budget.filter(|b| *b > 0);
        Self {
            objective,
            status: GoalStatus::Active,
            token_budget: budget,
            tokens_used: 0,
            start_time_ms: now,
            paused_at_ms: None,
            accumulated_active_ms: 0,
            blocked_attempts: 0,
            last_block_reason: None,
            created_at_ms: now,
            updated_at_ms: now,
            turns_executed: 0,
        }
    }

    /// 暂停（仅 active 可暂停）。
    pub fn pause(&mut self) -> bool {
        if self.status != GoalStatus::Active {
            return false;
        }
        let now = now_millis();
        self.accumulated_active_ms += now.saturating_sub(self.start_time_ms);
        self.paused_at_ms = Some(now);
        self.status = GoalStatus::Paused;
        self.updated_at_ms = now;
        true
    }

    /// 恢复（paused / blocked 可恢复，blocked 允许不经 pause 直接重启）。
    pub fn resume(&mut self) -> bool {
        if self.status != GoalStatus::Paused && self.status != GoalStatus::Blocked {
            return false;
        }
        let now = now_millis();
        if self.paused_at_ms.is_none() {
            // blocked 恢复：未暂停期间（含阻塞等待）计为活跃时长，避免时间回退。
            self.accumulated_active_ms += now.saturating_sub(self.start_time_ms);
        }
        self.start_time_ms = now;
        self.paused_at_ms = None;
        self.blocked_attempts = 0;
        self.last_block_reason = None;
        self.status = GoalStatus::Active;
        self.updated_at_ms = now;
        true
    }

    /// 标记达到 max_turns（幂等）。
    pub fn mark_max_turns(&mut self) -> bool {
        if self.status != GoalStatus::Active || self.turns_executed < MAX_GOAL_TURNS {
            return false;
        }
        self.status = GoalStatus::MaxTurns;
        self.updated_at_ms = now_millis();
        true
    }

    /// 解除自动续跑武装（阶段 D）：仅 Active 可迁移（幂等，重复 disarm 返回
    /// false）。会话 fork/resume 恢复后调用——自动续跑守卫链按非 Active
    /// 跳过，防止无人值守空烧；用户显式 `continue` 经 [`Self::continue_suspended`]
    /// 复活。
    pub fn disarm(&mut self) -> bool {
        if self.status != GoalStatus::Active {
            return false;
        }
        self.status = GoalStatus::Disarmed;
        self.updated_at_ms = now_millis();
        true
    }

    /// 从挂起态（max_turns / disarmed）继续（重置轮次计数，用户显式指令）。
    pub fn continue_suspended(&mut self) -> bool {
        if self.status != GoalStatus::MaxTurns && self.status != GoalStatus::Disarmed {
            return false;
        }
        let now = now_millis();
        self.turns_executed = 0;
        self.start_time_ms = now;
        self.paused_at_ms = None;
        self.blocked_attempts = 0;
        self.last_block_reason = None;
        self.status = GoalStatus::Active;
        self.updated_at_ms = now;
        true
    }

    /// 标记完成（手动覆盖）。
    pub fn complete(&mut self) -> bool {
        let now = now_millis();
        if self.status == GoalStatus::Active && self.paused_at_ms.is_none() {
            self.accumulated_active_ms += now.saturating_sub(self.start_time_ms);
        }
        self.status = GoalStatus::Complete;
        self.updated_at_ms = now;
        true
    }

    /// 编辑目标文案/预算（保留计账与轮次；Complete 不可编辑）。
    ///
    /// 预算受限目标提额复活：BudgetLimited 且新预算回到 `tokens_used` 之上时
    /// 迁移回 Active（镜像 [`Self::resume`] 的未暂停分支补记活跃时长）——否则
    /// 受限态是单行道，加预算也无法继续。
    pub fn edit(&mut self, objective: String, token_budget: Option<u64>) -> bool {
        if self.status == GoalStatus::Complete {
            return false;
        }
        self.objective = objective;
        if let Some(budget) = token_budget {
            self.token_budget = (budget > 0).then_some(budget);
        }
        if self.status == GoalStatus::BudgetLimited
            && self.token_budget.is_some_and(|b| b > self.tokens_used)
        {
            let now = now_millis();
            self.accumulated_active_ms += now.saturating_sub(self.start_time_ms);
            self.start_time_ms = now;
            self.status = GoalStatus::Active;
        }
        self.updated_at_ms = now_millis();
        true
    }

    /// 记录 token 消耗（仅 active；达到预算转 budget_limited）。
    pub fn add_tokens(&mut self, delta: u64) -> bool {
        if self.status != GoalStatus::Active || delta == 0 {
            return false;
        }
        self.tokens_used += delta;
        self.updated_at_ms = now_millis();
        if let Some(budget) = self.token_budget {
            if self.tokens_used >= budget {
                self.status = GoalStatus::BudgetLimited;
            }
        }
        true
    }

    /// 记录一次阻塞尝试（连续 3 次相同原因转 blocked）。
    pub fn record_blocked(&mut self, reason: &str) -> bool {
        if self.status != GoalStatus::Active {
            return false;
        }
        let normalised = reason.trim().to_lowercase();
        if let Some(last) = &self.last_block_reason {
            if last.trim().to_lowercase() != normalised {
                self.blocked_attempts = 0;
            }
        }
        self.last_block_reason = Some(reason.to_string());
        self.blocked_attempts += 1;
        self.updated_at_ms = now_millis();
        if self.blocked_attempts >= BLOCKED_CONSECUTIVE_THRESHOLD {
            self.status = GoalStatus::Blocked;
        }
        true
    }

    /// 标记回合错误熔断（一次性）。
    ///
    /// 与 [`Self::record_blocked`] 的三振计数不同：引擎级错误回合（模型错误、
    /// 上下文超限、压缩失败等）直接把 Active goal 迁移到 `Blocked`，防止自动
    /// 续跑在持续性错误下空烧轮次。仅 Active 可迁移；`reason` 记录错误来源。
    pub fn mark_turn_error(&mut self, reason: &str) -> bool {
        if self.status != GoalStatus::Active {
            return false;
        }
        self.status = GoalStatus::Blocked;
        self.last_block_reason = Some(reason.to_string());
        self.updated_at_ms = now_millis();
        true
    }

    /// 递增延续轮次。
    pub fn increment_turns(&mut self) -> u32 {
        self.turns_executed += 1;
        self.updated_at_ms = now_millis();
        self.turns_executed
    }

    /// 活跃耗时（排除暂停区间）。
    pub fn active_elapsed_ms(&self) -> u64 {
        let ongoing = if self.status == GoalStatus::Active && self.paused_at_ms.is_none() {
            now_millis().saturating_sub(self.start_time_ms)
        } else {
            0
        };
        self.accumulated_active_ms + ongoing
    }

    /// 格式化耗时，如 "3m 12s"。
    pub fn format_elapsed(&self) -> String {
        let seconds = self.active_elapsed_ms() / 1000;
        let minutes = seconds / 60;
        if minutes == 0 {
            format!("{seconds}s")
        } else {
            format!("{minutes}m {}s", seconds % 60)
        }
    }
}

/// goal 存储 — 负责 goal 状态持久化（阶段 D 事件化双轨）。
///
/// 会话绑定（`session_id` 提供）：transcript 事件流为唯一权威，`goal_change`
/// notice 记录全部迁移；无会话绑定：`goal.json` 直读写（工作区级兼容）。
#[derive(Clone)]
pub struct GoalStore {
    /// `<data_dir>/projects/<project-dir>[/<session-id>]/goal.json`。
    ///
    /// 会话隔离：`session_id` 为 `Some` 时，goal 绑定到具体会话（同一工作空间下
    /// 多会话各自独立目标与计账，同名不互相覆盖）；为 `None` 时保持工作区级
    /// （单会话/兼容场景，goal 为工作区共享）。
    pub path: PathBuf,
    /// 会话绑定 transcript JSONL（事件流权威载体）。`None` = 无会话绑定，
    /// 退回 `goal.json` 直读写。
    transcript_path: Option<PathBuf>,
}

/// transcript `goal_change` notice 的 subtype。
const GOAL_EVENT_SUBTYPE: &str = "goal_change";

impl GoalStore {
    /// 构造存储（复用 crate 内 `canonical_workspace_root` / `project_dir_for`，
    /// 保证与 settings 对齐）。
    ///
    /// `session_id` 为 `Some` 时按会话隔离（goal.json 路径含 `<session-id>/`
    /// 子目录，事件流写入同会话 transcript `<session-id>.jsonl`），为 `None`
    /// 时落盘到 `projects/<project-dir>/goal.json`（工作区级，无事件流）。
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::new_in`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 GoalStore::new_in(&UserPartition, ..)"
    )]
    #[allow(deprecated)]
    pub fn new(data_dir: &Path, workspace: &Path, session_id: Option<&str>) -> Self {
        // 过渡形态：委托 [`Self::new_in`]（调用瞬间读进程级当前用户构造分区）。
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
        Self {
            path,
            transcript_path,
        }
    }

    /// 从权威源加载：事件流投影 last-write-wins；空流且旧 `goal.json` 存在时
    /// seed 一次（幂等：流非空后不再读文件）；工作区级读 `goal.json`。
    pub fn load(&self) -> Option<GoalState> {
        let Some(tp) = &self.transcript_path else {
            return self.load_file();
        };
        match super::last_notice_payload(tp, GOAL_EVENT_SUBTYPE) {
            // 已有事件：投影 last-write-wins（`null` tombstone = 已清除）。
            Some(payload) => project_goal_payload(&payload),
            // 空流：旧 goal.json seed 一次进事件流（迁移期一次性导入）。
            None => {
                let goal = self.load_file()?;
                // seed 尽力写入：序列化不可失败（GoalState 纯数据），append
                // 失败不阻断本次投影返回（下次 load 重试 seed）。
                if let Ok(payload) = serde_json::to_string(&goal) {
                    let _ = append_goal_event(tp, &payload);
                }
                Some(goal)
            }
        }
    }

    /// 写回权威源：会话绑定 append `goal_change` 事件（`goal.json` 不再写入，
    /// 保持只读 seed 源）；工作区级写 `goal.json`。
    pub fn save(&self, goal: &GoalState) -> std::io::Result<()> {
        match &self.transcript_path {
            Some(tp) => append_goal_event(tp, &serde_json::to_string(goal).map_err(std::io::Error::other)?),
            None => self.save_file(goal),
        }
    }

    /// 清除（写入 tombstone 语义）：会话绑定 append `null` 事件（旧 goal.json
    /// 尽力删除，防 seed 复活）；工作区级删除文件。
    pub fn clear(&self) -> std::io::Result<()> {
        match &self.transcript_path {
            Some(tp) => {
                append_goal_event(tp, "null")?;
                remove_tombstone(&self.path)
            }
            None => remove_tombstone(&self.path),
        }
    }

    /// 旧 `goal.json` 直读（不存在返回 None）。
    fn load_file(&self) -> Option<GoalState> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }

    /// 旧 `goal.json` 直写（创建目录）。
    fn save_file(&self, goal: &GoalState) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(goal).map_err(std::io::Error::other)?;
        std::fs::write(&self.path, bytes)
    }
}

/// 删除 tombstone 文件（NotFound 容错）。
fn remove_tombstone(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 投影 goal_change payload：`null` = cleared，其余反序列化为 GoalState。
fn project_goal_payload(payload: &str) -> Option<GoalState> {
    if payload == "null" {
        return None;
    }
    serde_json::from_str(payload).ok()
}

/// 会话 transcript 追加一条 `goal_change` notice（log-only，不进模型上下文）。
///
/// 独立血缘锚点（`parent_uuid: None`）：goal 写入与 run 主链并发（续跑计账、
/// HTTP 命令），不读全文件回链；行级 append，`Session::load` 重建血缘时该
/// item 不参与 last_uuid 链。落盘失败告警不 panic（goal 状态可经下一次
/// 迁移自愈，主链不可因观测写入失败而中断）。
fn append_goal_event(transcript_path: &Path, payload: &str) -> std::io::Result<()> {
    let item = super::TranscriptItem {
        item_type: "notice".into(),
        uuid: Some(super::next_uuid()),
        parent_uuid: None,
        message: Some(super::TranscriptMessage {
            role: super::TranscriptRole::Notice,
            content: vec![super::TranscriptBlock::Text {
                text: payload.to_string(),
            }],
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
    let line = super::item_to_line(&item).map_err(std::io::Error::other)?;
    if let Some(parent) = transcript_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(transcript_path)?;
    f.write_all(line.as_bytes())?;
    f.write_all(b"\n")?;
    Ok(())
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "goal_tests.rs"]
mod tests;
