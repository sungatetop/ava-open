//! 自动化模块：定时任务 CRUD + `user.db` 持久化 + 后台调度器。
//!
//! 核心概念：
//! - 任务实体 `ScheduledTask`：描述 + 调度表达式 + 提示词 + 可选工作目录。
//! - 三种调度形态：cron（5/6 字段）、间隔（`*/5m`）、单次（`at:ISO`）。
//! - 调度器后台每 10s tick，扫描到期任务并触发；每个任务按会话模式在独立会话或绑定的单会话中执行。
//! - 状态机 `Idle → Running → Success/Failed`；`enabled` 独立控制启停。
//!
//! 存储：统一存于 `user.db` 的 `tasks` 表（v5 建表，v12 增加会话模式列，
//! v15 增加来源列 owner/butler——butler 自设任务信件型触发，A2-1），与 agents/providers 等共用。

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

use chrono::{DateTime, Local, Utc};
use cron::Schedule;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

use ava_harness::transcript::UserPartition;

use crate::db::DbPool;
use crate::seat::{SeatOwner, SeatSlot};
use crate::sessions::SessionService;

/// 最大并发执行任务数（进程内常量）。
const MAX_CONCURRENT_TASKS: usize = 5;

/// 任务执行看门狗：单次执行最长耗时。引擎/LLM 挂起时避免任务永久卡 `Running`。
const TASK_RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// 任务状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaskStatus {
    Idle,
    Running,
    Success,
    /// 最近一次执行失败（携带错误信息）。
    Failed(String),
}

impl TaskStatus {
    fn as_str(&self) -> String {
        match self {
            TaskStatus::Idle => "Idle".to_string(),
            TaskStatus::Running => "Running".to_string(),
            TaskStatus::Success => "Success".to_string(),
            TaskStatus::Failed(e) => format!("Failed:{e}"),
        }
    }

    fn from_str_opt(s: &str) -> Self {
        if s == "Idle" {
            TaskStatus::Idle
        } else if s == "Running" {
            TaskStatus::Running
        } else if s == "Success" {
            TaskStatus::Success
        } else if let Some(err) = s.strip_prefix("Failed:") {
            TaskStatus::Failed(err.to_string())
        } else {
            TaskStatus::Idle
        }
    }
}

/// 任务会话模式：每次触发如何选择执行会话。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    /// 每次触发新建独立会话（默认，向后兼容）。
    #[default]
    Independent,
    /// 任务绑定一个持久会话，每次触发在同一会话中继续（具备跨轮上下文记忆）。
    Single,
}

impl SessionMode {
    fn as_str(self) -> &'static str {
        match self {
            SessionMode::Independent => "independent",
            SessionMode::Single => "single",
        }
    }

    fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "independent" => Some(SessionMode::Independent),
            "single" => Some(SessionMode::Single),
            _ => None,
        }
    }
}

/// 任务来源（A2-1）：用户创建（缺省）或管家自设。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskSource {
    /// 用户经 UI/API 创建的任务（缺省，向后兼容）。
    #[default]
    Owner,
    /// 管家经 `schedule_task` 自主创建的提醒/跟进任务（信件型触发）。
    Butler,
}

impl TaskSource {
    fn as_str(self) -> &'static str {
        match self {
            TaskSource::Owner => "owner",
            TaskSource::Butler => "butler",
        }
    }

    fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "owner" => Some(TaskSource::Owner),
            "butler" => Some(TaskSource::Butler),
            _ => None,
        }
    }
}

/// 任务实体（对外 DTO，镜像设计文档 §4.1）。
#[derive(Debug, Clone, Serialize)]
pub struct ScheduledTask {
    pub id: String,
    pub description: String,
    pub cron: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    pub session_mode: SessionMode,
    /// 任务来源：owner（用户创建）或 butler（管家自设，A2-1）。
    pub source: TaskSource,
    /// 单会话模式绑定的会话 id（仅 Single 模式有值）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run: Option<String>,
    pub created_at: String,
    pub status: TaskStatus,
}

/// 创建/更新任务的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct TaskInput {
    pub description: String,
    pub cron: String,
    pub prompt: String,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub session_mode: SessionMode,
    /// 来源仅在创建时写入（butler 任务经 `schedule_task` 工具指定）；更新路径
    /// 不回写此列，UI 编辑不改变任务归属。
    #[serde(default)]
    pub source: TaskSource,
}

/// 任务管理：基于 `user.db` 的 `tasks` 表。
pub struct TaskManager {
    pool: DbPool,
    /// 座位槽：请求期分区解析按座位（未绑定回退公共根）。
    seat: Arc<SeatSlot>,
    /// 当前运行任务数（并发控制，进程内）。
    active_tasks: Arc<AtomicUsize>,
    /// 进程内运行中任务 id 集合：`Running` 判定的唯一权威（DB status 仅作展示），重启后天然自愈。
    running_ids: Mutex<HashSet<String>>,
}

impl TaskManager {
    /// 打开（或创建）`user.db`（v5 迁移会建 tasks 表）。
    pub fn new(data_dir: &Path) -> Self {
        let pool =
            crate::db::init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        let seat = SeatSlot::new();
        // 启动恢复：上次进程中断遗留的 Running 任务回置 Idle，避免被调度器永久跳过。
        if let Ok(conn) = pool.get_seated(&seat) {
            if let Err(e) =
                conn.execute("UPDATE tasks SET status='Idle' WHERE status='Running'", [])
            {
                eprintln!("[Tasks] 启动恢复失败: {e}");
            }
        }
        Self {
            pool,
            seat,
            active_tasks: Arc::new(AtomicUsize::new(0)),
            running_ids: Mutex::new(HashSet::new()),
        }
    }

    /// 绑定座位槽（装配期注入；未绑定时各操作落公共根库）。
    pub fn with_seat(mut self, seat: Arc<SeatSlot>) -> Self {
        self.seat = seat;
        self
    }

    /// 创建任务，计算初始 next_run 并持久化。
    pub async fn add_task(&self, input: TaskInput) -> Result<String, String> {
        Self::validate_input(&input)?;
        let id = Self::uuid();
        let now = Utc::now();
        let next_run = self.calculate_next_run(&input.cron, now);
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "INSERT INTO tasks (id, description, cron, prompt, workspace_path, enabled,
                 last_run, next_run, created_at, status, session_mode, source)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, NULL, ?6, ?7, 'Idle', ?8, ?9)",
            params![
                id,
                input.description,
                input.cron,
                input.prompt,
                input.workspace_path,
                next_run.map(|d| d.to_rfc3339()),
                now.to_rfc3339(),
                input.session_mode.as_str(),
                input.source.as_str(),
            ],
        )
        .map_err(|e| format!("写入任务失败: {e}"))?;
        Ok(id)
    }

    /// 更新任务；若 cron 变化则重新计算 next_run。
    pub async fn update_task(&self, id: &str, input: TaskInput) -> Result<(), String> {
        Self::validate_input(&input)?;
        let existing = self.get(id).ok_or_else(|| format!("未知任务: {id}"))?;
        let next_run = if existing.cron != input.cron {
            self.calculate_next_run(&input.cron, Utc::now())
        } else {
            existing
                .next_run
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc))
        };
        let conn = self.pool.get_seated(&self.seat)?;
        // 切回独立会话时清空绑定；保持单会话模式则保留既有绑定会话。
        let session_id = if input.session_mode == SessionMode::Single {
            existing.session_id
        } else {
            None
        };
        conn.execute(
            "UPDATE tasks SET description=?1, cron=?2, prompt=?3, workspace_path=?4, next_run=?5,
                 session_mode=?6, session_id=?7
             WHERE id=?8",
            params![
                input.description,
                input.cron,
                input.prompt,
                input.workspace_path,
                next_run.map(|d| d.to_rfc3339()),
                input.session_mode.as_str(),
                session_id,
                id,
            ],
        )
        .map_err(|e| format!("更新任务失败: {e}"))?;
        Ok(())
    }

    /// 绑定单会话模式的会话 id（仅 Single 模式首次触发或重绑时调用）。
    pub async fn bind_session(&self, id: &str, session_id: &str) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        let n = conn
            .execute(
                "UPDATE tasks SET session_mode='single', session_id=?1 WHERE id=?2",
                params![session_id, id],
            )
            .map_err(|e| format!("绑定任务会话失败: {e}"))?;
        if n == 0 {
            return Err(format!("未知任务: {id}"));
        }
        Ok(())
    }

    /// 删除任务。
    pub async fn remove_task(&self, id: &str) -> Result<bool, String> {
        let conn = self.pool.get_seated(&self.seat)?;
        let n = conn
            .execute("DELETE FROM tasks WHERE id=?1", [id])
            .map_err(|e| format!("删除任务失败: {e}"))?;
        Ok(n > 0)
    }

    /// 列出所有任务（按创建时间倒序）。
    pub async fn list_tasks(&self) -> Vec<ScheduledTask> {
        self.list_tasks_blocking()
    }

    /// 按 id 获取任务。
    pub fn get(&self, id: &str) -> Option<ScheduledTask> {
        self.list_tasks_blocking().into_iter().find(|t| t.id == id)
    }

    fn list_tasks_blocking(&self) -> Vec<ScheduledTask> {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT id, description, cron, prompt, workspace_path, enabled,
                    last_run, next_run, created_at, status, session_mode, session_id, source
             FROM tasks ORDER BY created_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let tasks: Vec<ScheduledTask> = match stmt.query_map([], Self::row_to_task) {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        };
        tasks
    }

    /// 统计指定来源的任务数（butler 自设任务上限校验用，A2-1）。
    pub fn count_by_source(&self, source: TaskSource) -> usize {
        let Ok(conn) = self.pool.get_seated(&self.seat) else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE source=?1",
            [source.as_str()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) as usize
    }

    /// 启停任务。
    pub async fn toggle_task(&self, id: &str, enabled: bool) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        let n = conn
            .execute(
                "UPDATE tasks SET enabled=?1 WHERE id=?2",
                params![enabled as i32, id],
            )
            .map_err(|e| format!("切换任务状态失败: {e}"))?;
        if n == 0 {
            return Err(format!("未知任务: {id}"));
        }
        Ok(())
    }

    /// 标记任务开始运行（记录 last_run、置 Running、计算下次运行）。
    pub async fn mark_task_run_started(&self, id: &str, now: DateTime<Utc>) -> Result<(), String> {
        let existing = self.get(id).ok_or_else(|| format!("未知任务: {id}"))?;
        let (next_run, enabled) = self.schedule_after(&existing, now);
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "UPDATE tasks SET last_run=?1, next_run=?2, enabled=?3, status='Running' WHERE id=?4",
            params![
                now.to_rfc3339(),
                next_run.map(|d| d.to_rfc3339()),
                enabled as i32,
                id
            ],
        )
        .map_err(|e| format!("更新任务运行状态失败: {e}"))?;
        Ok(())
    }

    /// 信件型触发落账（butler 自设任务，A2-1）：记录 last_run / 计算下次 /
    /// 一次性任务自动禁用，但不置 `Running`——提醒无 task 会话执行生命周期，
    /// 没有收尾方回写状态。
    pub async fn mark_task_reminded(&self, id: &str, now: DateTime<Utc>) -> Result<(), String> {
        let existing = self.get(id).ok_or_else(|| format!("未知任务: {id}"))?;
        let (next_run, enabled) = self.schedule_after(&existing, now);
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "UPDATE tasks SET last_run=?1, next_run=?2, enabled=?3 WHERE id=?4",
            params![
                now.to_rfc3339(),
                next_run.map(|d| d.to_rfc3339()),
                enabled as i32,
                id
            ],
        )
        .map_err(|e| format!("更新任务运行状态失败: {e}"))?;
        Ok(())
    }

    /// 本次触发后的 `(next_run, enabled)`：一次性任务（`at:`）自动禁用。
    fn schedule_after(
        &self,
        task: &ScheduledTask,
        now: DateTime<Utc>,
    ) -> (Option<DateTime<Utc>>, bool) {
        if task.cron.starts_with("at:") {
            (None, false)
        } else {
            (self.calculate_next_run(&task.cron, now), task.enabled)
        }
    }

    /// 更新任务状态（成功/失败）。
    pub async fn update_task_status(&self, id: &str, status: TaskStatus) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute(
            "UPDATE tasks SET status=?1 WHERE id=?2",
            params![status.as_str(), id],
        )
        .map_err(|e| format!("更新任务状态失败: {e}"))?;
        Ok(())
    }

    /// 当前运行任务数。
    pub fn active_count(&self) -> usize {
        self.active_tasks.load(Ordering::SeqCst)
    }

    /// 任务是否在进程内运行中。
    pub fn is_running(&self, id: &str) -> bool {
        self.running_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(id)
    }

    /// 原子占用运行槽位：若任务已在进程内运行则返回 false。
    pub fn try_begin_run(&self, id: &str) -> bool {
        self.running_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string())
    }

    /// 释放运行槽位（任务结束或启动失败时调用）。
    pub fn release_run(&self, id: &str) {
        self.running_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }

    /// 运行任务数 +1（触发任务前调用）。
    pub fn inc_active(&self) {
        self.active_tasks.fetch_add(1, Ordering::SeqCst);
    }

    /// 运行任务数 -1（任务结束调用）。
    pub fn dec_active(&self) {
        self.active_tasks.fetch_sub(1, Ordering::SeqCst);
    }

    /// 并发上限。
    pub fn max_concurrent(&self) -> usize {
        MAX_CONCURRENT_TASKS
    }

    /// 计算下次运行时间（`pub(crate)`：`schedule_task` 工具复用作 when 入参校验器）。
    pub(crate) fn calculate_next_run(
        &self,
        cron_str: &str,
        base: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        if cron_str.starts_with("*/") {
            let inner = cron_str.trim_end_matches(['s', 'm', 'h', 'd']);
            let val = inner[2..].parse::<i64>().ok()?;
            if cron_str.ends_with('s') {
                Some(base + chrono::Duration::seconds(val))
            } else if cron_str.ends_with('m') {
                Some(base + chrono::Duration::minutes(val))
            } else if cron_str.ends_with('h') {
                Some(base + chrono::Duration::hours(val))
            } else if cron_str.ends_with('d') {
                Some(base + chrono::Duration::days(val))
            } else {
                None
            }
        } else if let Some(rest) = cron_str.strip_prefix("at:") {
            DateTime::parse_from_rfc3339(rest)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        } else {
            let mut normalized = cron_str.to_string();
            if cron_str.split_whitespace().count() == 5 {
                normalized = format!("0 {cron_str}");
            }
            if let Ok(schedule) = Schedule::from_str(&normalized) {
                let local_base = base.with_timezone(&Local);
                schedule
                    .after(&local_base)
                    .next()
                    .map(|dt| dt.with_timezone(&Utc))
            } else {
                None
            }
        }
    }

    fn validate_input(input: &TaskInput) -> Result<(), String> {
        if input.description.trim().is_empty() {
            return Err("任务描述不能为空".into());
        }
        if input.prompt.trim().is_empty() {
            return Err("任务提示词不能为空".into());
        }
        if input.cron.trim().is_empty() {
            return Err("调度表达式不能为空".into());
        }
        Ok(())
    }

    fn row_to_task(r: &rusqlite::Row) -> rusqlite::Result<ScheduledTask> {
        let enabled: i32 = r.get(5)?;
        let status_str: String = r.get(9)?;
        let session_mode: String = r.get(10)?;
        let source: String = r.get(12)?;
        Ok(ScheduledTask {
            id: r.get(0)?,
            description: r.get(1)?,
            cron: r.get(2)?,
            prompt: r.get(3)?,
            workspace_path: r.get(4)?,
            enabled: enabled != 0,
            last_run: r.get(6)?,
            next_run: r.get(7)?,
            created_at: r.get(8)?,
            status: TaskStatus::from_str_opt(&status_str),
            // 未知历史值一律回退独立会话（与迁移默认一致），避免脏数据阻断调度。
            session_mode: SessionMode::from_str_opt(&session_mode)
                .unwrap_or(SessionMode::Independent),
            // 未知来源按 Owner 处理（与迁移默认一致，避免脏数据改变调度行为）。
            source: TaskSource::from_str_opt(&source).unwrap_or(TaskSource::Owner),
            session_id: r.get(11)?,
        })
    }

    fn uuid() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("task_{nanos:x}")
    }
}

/// 后台调度器：周期 tick 扫描到期任务并触发执行。
pub struct Scheduler {
    manager: Arc<TaskManager>,
    sessions: Arc<SessionService>,
    /// 全局事件广播（`sessions_changed`）：任务开始/结束时通知前端刷新侧边栏。
    events: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// 当前座位槽（P5）：任务按座位分区执行，未登录时暂停调度。
    seat: Arc<SeatSlot>,
}

impl Scheduler {
    pub fn new(
        manager: Arc<TaskManager>,
        sessions: Arc<SessionService>,
        events: tokio::sync::broadcast::Sender<serde_json::Value>,
        seat: Arc<SeatSlot>,
    ) -> Self {
        Self {
            manager,
            sessions,
            events,
            seat,
        }
    }

    /// 启动调度循环（每 10s tick）。
    pub async fn start(self) {
        loop {
            if let Err(e) = self.tick().await {
                eprintln!("[Scheduler] tick failed: {e}");
            }
            tokio::time::sleep(tokio::time::Duration::from_secs(10)).await;
        }
    }

    /// 一次扫描：触发所有到期且未运行、并发未满的任务。
    pub async fn tick(&self) -> Result<(), String> {
        // 未登录（无常驻座位）时暂停调度：任务归属登录用户分区，禁止落到公共根。
        let Some(seat) = self.seat.current() else {
            return Ok(());
        };
        let partition = seat.partition().clone();
        let now = Utc::now();
        let tasks = self.manager.list_tasks().await;
        for task in tasks {
            // Running 判定基于进程内集合（DB status 仅作展示，重启后天然自愈）。
            if !task.enabled || self.manager.is_running(&task.id) {
                continue;
            }
            let due = task
                .next_run
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| now >= dt)
                .unwrap_or(false);
            if !due {
                continue;
            }
            match task.source {
                // butler 自设任务：信件型触发，不走并发上限与 task 会话派生（A2-1）。
                TaskSource::Butler => self.butler_trigger(&task, &seat).await,
                TaskSource::Owner => {
                    if self.manager.active_count() >= self.manager.max_concurrent() {
                        eprintln!(
                            "[Scheduler] max concurrent reached, skipping: {}",
                            task.description
                        );
                        continue;
                    }
                    self.trigger(&task, &partition).await;
                }
            }
        }
        Ok(())
    }

    /// butler 自设任务触发（A2-1）：投递提醒信件，**永不派生 task 会话**——
    /// 与用户任务的本质区别；信件走 steering 队列，合流与背压由 letter.rs 承担。
    ///
    /// 门禁：kill switch / 静默时段跳过（不 mark，一次性任务 next_run 已过期，
    /// 静默结束后下一轮 tick 自然补触发）；butler 会话缺失留痕跳过。
    async fn butler_trigger(&self, task: &ScheduledTask, seat: &SeatOwner) {
        let attention = crate::butler::attention::AttentionStore::new_in(seat.partition()).load();
        if !butler_trigger_allowed(&attention) {
            return;
        }
        let Some(butler_id) = self
            .sessions
            .find_session_id_by_type(seat.partition(), crate::butler::BUTLER_SESSION_TYPE)
        else {
            eprintln!(
                "[Scheduler] butler 会话未就绪，跳过提醒: {}",
                task.description
            );
            return;
        };
        let brief = format!("[定时提醒] {}：{}", task.description, task.prompt);
        if let Err(e) = crate::butler::letter::deliver(&self.sessions, &butler_id, brief).await {
            eprintln!("[Scheduler] butler 提醒投递失败: {e}");
            return;
        }
        if let Err(e) = self.manager.mark_task_reminded(&task.id, Utc::now()).await {
            eprintln!("[Scheduler] butler 提醒落账失败: {e}");
        }
    }

    /// 触发单个任务：在独立会话中执行 prompt，并更新状态。
    async fn trigger(&self, task: &crate::tasks::ScheduledTask, partition: &UserPartition) {
        let task_id = task.id.clone();
        // 原子占位，防止与「立即执行」并发重复触发。
        if !self.manager.try_begin_run(&task_id) {
            return;
        }
        if let Err(e) = self
            .manager
            .mark_task_run_started(&task_id, Utc::now())
            .await
        {
            eprintln!("[Scheduler] mark run started failed: {e}");
            self.manager.release_run(&task_id);
            return;
        }
        self.manager.inc_active();
        // 广播 sessions_changed：任务会话即时出现在前端侧边栏。
        let _ = self
            .events
            .send(serde_json::json!({ "type": "sessions_changed" }));

        spawn_task_execution(
            task.clone(),
            Arc::clone(&self.sessions),
            Arc::clone(&self.manager),
            self.events.clone(),
            partition.clone(),
        );
    }
}

/// butler 任务触发门禁（A2-1）：kill switch / 静默时段一律跳过（复用心跳同款
/// 门禁语义，§5.5）。`true` = 允许投递提醒信件。
fn butler_trigger_allowed(attention: &crate::butler::attention::AttentionState) -> bool {
    !attention.kill_switch && !attention.is_quiet_now()
}

/// 后台执行任务并在结束后收尾（更新状态、释放运行槽位、广播事件）。
///
/// 运行占位（`try_begin_run` / `mark_task_run_started` / `inc_active`）由调用方先行完成；
/// 本函数负责：按会话模式解析执行会话 → 等待执行完成（带看门狗超时）→ 收尾。
/// 供「立即执行」端点与调度器共用，保证状态收尾与超时语义一致。
pub fn spawn_task_execution(
    task: ScheduledTask,
    sessions: Arc<SessionService>,
    manager: Arc<TaskManager>,
    events: tokio::sync::broadcast::Sender<serde_json::Value>,
    // 执行归属分区（调度器传座位分区；HTTP 立即执行传请求侧解析的分区）。
    partition: UserPartition,
) {
    let task_id = task.id.clone();
    let description = task.description.clone();
    let prompt = format!(
        "这是一个定时任务，请直接完成它。对于多步骤工作，先创建待办清单，边工作边更新进度，最后完成任务。你的任务是：{}",
        task.prompt
    );
    tokio::spawn(async move {
        // 解析本次执行的会话：独立模式每次新建；单会话模式复用绑定会话（缺失时重建并落库）。
        let resolved = async {
            match task.session_mode {
                SessionMode::Independent => {
                    let info = sessions
                        .create(&partition, task.workspace_path.as_deref(), "task")
                        .await?;
                    // 任务会话以任务描述作为标题，便于在侧边栏识别。
                    let _ = sessions.rename(&partition, &info.id, &description).await;
                    Ok(info.id)
                }
                SessionMode::Single => {
                    if let Some(id) = task.session_id.as_deref() {
                        if sessions.get(&partition, id).await.is_ok() {
                            return Ok(id.to_string());
                        }
                    }
                    // 首次触发或绑定会话已被删除：新建并绑定落库；
                    // 仅创建时以任务描述命名，后续触发沿用既有标题（避免覆盖用户改名）。
                    let info = sessions
                        .create(&partition, task.workspace_path.as_deref(), "task")
                        .await?;
                    let _ = sessions.rename(&partition, &info.id, &description).await;
                    manager.bind_session(&task_id, &info.id).await?;
                    Ok(info.id)
                }
            }
        }
        .await;
        let result = match resolved {
            Ok(id) => {
                match tokio::time::timeout(
                    TASK_RUN_TIMEOUT,
                    sessions.run_and_wait(&partition, &id, prompt),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(format!(
                        "执行超时（超过 {} 分钟），已中止本次运行",
                        TASK_RUN_TIMEOUT.as_secs() / 60
                    )),
                }
            }
            Err(e) => Err(e),
        };
        let status = match &result {
            Ok(_) => TaskStatus::Success,
            Err(e) => TaskStatus::Failed(e.clone()),
        };
        if let Err(e) = manager.update_task_status(&task_id, status).await {
            eprintln!("[Tasks] update status failed: {e}");
        }
        manager.release_run(&task_id);
        manager.dec_active();
        // 广播 sessions_changed：前端侧边栏感知任务会话更新（新消息/结束）。
        let _ = events.send(serde_json::json!({ "type": "sessions_changed" }));
        match result {
            Ok(resp) => println!("[Tasks] task '{description}' completed: {resp}"),
            Err(e) => eprintln!("[Tasks] task '{description}' failed: {e}"),
        }
    });
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tests;
