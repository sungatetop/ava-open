//! Job 运行时核心：所有权内建、settle 一等事件、消费游标托管（对齐 dsh JobRegistry）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use tokio::sync::{broadcast, watch};

use super::ring::{Channel, OutputRing, RingRead};
use super::spill::SpillStore;
use super::types::{
    JobCancel, JobId, JobOutcome, JobSpec, JobStatus, JobView, KillOrigin, SessionId,
};

/// owner 并发任务上限（Running/Stopping 计数）。
pub const DEFAULT_MAX_JOBS_PER_OWNER: usize = 10;
/// 运行期输出保留（字节）。
pub const DEFAULT_LIVE_RETENTION: usize = 256 * 1024;
/// settle 后输出保留（字节）。
pub const SETTLED_RETENTION: usize = 16 * 1024;
/// settle 事件随带的输出尾部预览上限（字节），通知文案内嵌用。
pub const OUTPUT_TAIL_LIMIT: usize = 1024;
/// cleanup 等待单个任务 settle 的兜底超时（生产者契约保证会 settle，此为防御）。
const CLEANUP_WAIT: Duration = Duration::from_secs(5);

/// 统一错误：未知任务 / 越权 / 超限 / 进程启动失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobError {
    Unknown(JobId),
    OwnerMismatch(JobId),
    LimitReached { owner: SessionId, max: usize },
    Spawn(String),
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "unknown job {id}"),
            Self::OwnerMismatch(id) => write!(f, "job {id} belongs to another session"),
            Self::LimitReached { owner, max } => {
                write!(f, "session {owner} reached the concurrent job limit ({max})")
            }
            Self::Spawn(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for JobError {}

/// kill 结果：已请求终止，或任务已处于终态（幂等，非错误）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillResult {
    Requested,
    AlreadyFinished,
}

/// settle 事件（经 [`JobRegistry::subscribe_settled`] 广播给通知接线方）。
///
/// `awaited`：settle 时是否有 waiter 正在 `wait`（用于通知防重——
/// 已被 wait 收集的终态无需再注入通知）。
#[derive(Debug, Clone)]
pub struct SettledEvent {
    pub id: JobId,
    pub owner: SessionId,
    /// 任务标签（命令文本），通知展示用。
    pub label: String,
    pub outcome: JobOutcome,
    pub awaited: bool,
    /// kill 请求来源含模型（[`KillOrigin::Model`]）时置位：kill 工具结果即
    /// 送达，通知方应抑制本次 settle 通知。
    pub killed_by_model: bool,
    /// 输出尾部预览（≤ [`OUTPUT_TAIL_LIMIT`] 字节；超出时以 `…` 前缀截断），
    /// 无输出为 `None`。settle_trim 收缩前自输出环导出，随事件带出——通知
    /// 文案可直接内嵌，接收方无需再读盘取回。
    pub output_tail: Option<String>,
}

/// 裁取输出尾部预览：空输出返回 `None`；≤ [`OUTPUT_TAIL_LIMIT`] 字节原样
/// 返回；超出时按字节截断并对齐 char 边界，以 `…` 前缀标记截断。
fn output_tail(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    if text.len() <= OUTPUT_TAIL_LIMIT {
        return Some(text.to_owned());
    }
    let mut start = text.len() - OUTPUT_TAIL_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    Some(format!("…{}", &text[start..]))
}

struct JobRecord {
    view: JobView,
    ring: OutputRing,
    cancel: Arc<dyn JobCancel>,
    settle_tx: watch::Sender<Option<JobOutcome>>,
    waiting: usize,
    /// 任一 [`KillOrigin::Model`] 的 kill 请求即置位，随 [`SettledEvent`] 带出。
    killed_by_model: bool,
}

struct Inner {
    next: u64,
    jobs: HashMap<JobId, JobRecord>,
    max_per_owner: usize,
}

/// Job 注册表：身份、生命周期、输出环与等待原语的唯一权威。
pub struct JobRegistry {
    inner: Mutex<Inner>,
    settled_tx: broadcast::Sender<SettledEvent>,
    live_retention: usize,
    /// settle 转存根目录（可覆盖注入；未注入 = 不转存）。
    /// 用户分区感知：装配期传未登录回退根，登录/切号后由调用方重设到
    /// `users/<uid>/jobs/`（set 幂等覆盖，取值时克隆，不持读锁跨写）。
    spill_root: RwLock<Option<PathBuf>>,
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl JobRegistry {
    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn new() -> Self {
        Self::with_max_per_owner(DEFAULT_MAX_JOBS_PER_OWNER)
    }

    pub fn with_max_per_owner(max_per_owner: usize) -> Self {
        let (settled_tx, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner { next: 1, jobs: HashMap::new(), max_per_owner }),
            settled_tx,
            live_retention: DEFAULT_LIVE_RETENTION,
            spill_root: RwLock::new(None),
        }
    }

    /// 注入 settle 转存根目录（可重复调用，后设覆盖：登录/切号后重设到当前
    /// 用户分区）。注入后，任务 settle 时把输出环全量快照写至
    /// `<root>/<owner>/<job>.log`，会话销毁（[`Self::cleanup_owner`]）连带删除该 owner 目录。
    pub fn set_spill_root(&self, root: PathBuf) {
        *self
            .spill_root
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(root);
    }

    /// 启动任务：上限检查 → 原子注册。进程 spawn 由调用方先行完成后将
    /// 终止钩子注入（registry 不持有进程句柄）。
    pub fn start(&self, spec: JobSpec, cancel: Arc<dyn JobCancel>) -> Result<JobId, JobError> {
        let mut inner = self.lock_inner();
        let live = inner
            .jobs
            .values()
            .filter(|r| r.view.owner == spec.owner && !r.view.status.is_terminal())
            .count();
        if live >= inner.max_per_owner {
            return Err(JobError::LimitReached { owner: spec.owner, max: inner.max_per_owner });
        }
        let id = JobId::new(spec.kind, inner.next);
        inner.next += 1;
        let (settle_tx, _) = watch::channel(None);
        let view = JobView {
            id,
            label: spec.label,
            owner: spec.owner,
            status: JobStatus::Running,
            started_at: now_ms(),
            finished_at: None,
            output_total: 0,
            output_earliest: 0,
            outcome: None,
            log_file: None,
        };
        inner.jobs.insert(
            id,
            JobRecord {
                view,
                ring: OutputRing::new(self.live_retention),
                cancel,
                settle_tx,
                waiting: 0,
                killed_by_model: false,
            },
        );
        Ok(id)
    }

    /// 生产者泵入增量输出（未知 / 已 settle 的 id 静默忽略）。
    pub fn append(&self, id: &JobId, channel: Channel, text: &str) {
        let mut inner = self.lock_inner();
        let Some(record) = inner.jobs.get_mut(id) else { return };
        if record.view.status.is_terminal() {
            return;
        }
        record.ring.append(channel, text);
        record.view.output_total = record.ring.total();
        record.view.output_earliest = record.ring.earliest();
    }

    /// 结算：first-wins（重复 / 非终态 status 返回 false）。
    ///
    /// 收紧 retention、广播 watch 与 [`SettledEvent`]（`awaited` 取决于
    /// 此刻是否有 waiter）。已注入 spill 根目录时，在 retention 收缩**前**
    /// 导出输出环全量并写盘（锁外），路径回填 [`JobView::log_file`]。
    pub fn settle(&self, id: &JobId, outcome: JobOutcome) -> bool {
        if !outcome.status.is_terminal() {
            return false;
        }
        let (event, spill) = {
            let mut inner = self.lock_inner();
            let Some(record) = inner.jobs.get_mut(id) else { return false };
            if record.view.outcome.is_some() {
                return false;
            }
            // 全量导出先于 settle_trim 收缩（终态环只剩 16KB 尾部）：转存文本
            // 与通知尾部预览同源；预览在锁内裁剪，随 SettledEvent 带出。
            let output = record.ring.export();
            let output_tail = output_tail(&output);
            let spill = self
                .spill_root
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .map(|root| (SpillStore::new(&root), output, record.view.owner.clone()));
            record.ring.settle_trim(SETTLED_RETENTION);
            record.view.status = outcome.status;
            record.view.finished_at = Some(now_ms());
            record.view.output_total = record.ring.total();
            record.view.output_earliest = record.ring.earliest();
            record.view.outcome = Some(outcome.clone());
            let awaited = record.waiting > 0;
            let _ = record.settle_tx.send(Some(outcome.clone()));
            let label = record.view.label.clone();
            let event = SettledEvent {
                id: *id,
                owner: record.view.owner.clone(),
                label,
                outcome,
                awaited,
                killed_by_model: record.killed_by_model,
                output_tail,
            };
            (event, spill)
        };
        // 锁外写盘（文件 ≤ live retention 上限，同步写可接受；失败静默降级，
        // 不影响 settle 语义——转存是观测增强，非正确性依赖）。
        let log_file = spill.and_then(|(store, text, owner)| {
            store.write(&owner, id, &text).map(|p| p.to_string_lossy().into_owned())
        });
        if let Some(path) = log_file {
            if let Some(record) = self.lock_inner().jobs.get_mut(id) {
                record.view.log_file = Some(path);
            }
        }
        let _ = self.settled_tx.send(event);
        true
    }

    /// 有界等待：settle 或超时即返回投影（超时是正常结果，非错误）。
    /// 仅对未知或越权任务返回 [`JobError`]。
    pub async fn wait(
        &self,
        id: &JobId,
        owner: &SessionId,
        timeout: Duration,
    ) -> Result<JobView, JobError> {
        let mut rx = {
            let mut inner = self.lock_inner();
            let record = record_of(&mut inner.jobs, *id, owner)?;
            record.waiting += 1;
            record.settle_tx.subscribe()
        };
        if rx.borrow_and_update().is_none() {
            tokio::select! {
                _ = rx.changed() => {}
                _ = tokio::time::sleep(timeout) => {}
            }
        }
        let mut inner = self.lock_inner();
        let record = record_of(&mut inner.jobs, *id, owner)?;
        record.waiting = record.waiting.saturating_sub(1);
        Ok(record.view.clone())
    }

    /// 托管消费游标读取（排除 `Log`）：registry 持游标，模型零簿记。
    pub fn read(&self, id: &JobId, owner: &SessionId) -> Result<RingRead, JobError> {
        let mut inner = self.lock_inner();
        let record = record_of(&mut inner.jobs, *id, owner)?;
        record.view.output_earliest = record.ring.earliest();
        Ok(record.ring.read())
    }

    /// 观察式偏移读（含 `Log`），不影响消费游标。
    pub fn read_at(&self, id: &JobId, owner: &SessionId, from: u64) -> Result<RingRead, JobError> {
        let mut inner = self.lock_inner();
        let record = record_of(&mut inner.jobs, *id, owner)?;
        Ok(record.ring.read_at(from))
    }

    /// 请求终止：幂等；置 `Stopping` 并转发 cancel 钩子，最终 settle 由
    /// 生产者完成（契约）。`origin == KillOrigin::Model` 时置位
    /// `killed_by_model`（任一 Model 来源即置位，永不清除，settle 通知由此
    /// 抑制）；`AlreadyFinished` 路径不置位。
    ///
    /// cancel 钩子在**锁外**调用：钩子实现可能同步杀进程并回调
    /// [`Self::settle`]，持锁转发会自死锁。
    pub fn kill(
        &self,
        id: &JobId,
        owner: &SessionId,
        reason: &str,
        origin: KillOrigin,
    ) -> Result<KillResult, JobError> {
        let cancel = {
            let mut inner = self.lock_inner();
            let record = record_of(&mut inner.jobs, *id, owner)?;
            if record.view.status.is_terminal() {
                return Ok(KillResult::AlreadyFinished);
            }
            if origin == KillOrigin::Model {
                record.killed_by_model = true;
            }
            record.view.status = JobStatus::Stopping;
            Arc::clone(&record.cancel)
        };
        cancel.cancel(reason);
        Ok(KillResult::Requested)
    }

    /// 投影读取（owner 校验）。
    pub fn get(&self, id: &JobId, owner: &SessionId) -> Result<JobView, JobError> {
        let mut inner = self.lock_inner();
        let record = record_of(&mut inner.jobs, *id, owner)?;
        Ok(record.view.clone())
    }

    /// owner 的全部任务投影（按启动序）。
    pub fn list(&self, owner: &SessionId) -> Vec<JobView> {
        let inner = self.lock_inner();
        let mut views: Vec<JobView> =
            inner.jobs.values().filter(|r| &r.view.owner == owner).map(|r| r.view.clone()).collect();
        views.sort_by_key(|v| v.id);
        views
    }

    /// 会话销毁清理：kill 全部存活任务并等待 settle（兜底超时），移除该
    /// owner 全部记录（含已 settle），返回清理的任务数。
    pub async fn cleanup_owner(&self, owner: &SessionId) -> usize {
        // cancel 钩子在**锁外**调用（同 [`Self::kill`]：钩子可能回调 settle）。
        let targets: Vec<(JobId, Arc<dyn JobCancel>)> = {
            let mut inner = self.lock_inner();
            inner
                .jobs
                .values_mut()
                .filter(|r| &r.view.owner == owner && !r.view.status.is_terminal())
                .map(|r| {
                    r.view.status = JobStatus::Stopping;
                    (r.view.id, Arc::clone(&r.cancel))
                })
                .collect()
        };
        for (_, cancel) in &targets {
            cancel.cancel("session disposed");
        }
        for (id, _) in &targets {
            let deadline = tokio::time::Instant::now() + CLEANUP_WAIT;
            while tokio::time::Instant::now() < deadline {
                let settled = {
                    let inner = self.lock_inner();
                    inner.jobs.get(id).is_none_or(|r| r.view.status.is_terminal())
                };
                if settled {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        let mut inner = self.lock_inner();
        let before = inner.jobs.len();
        inner.jobs.retain(|_, r| &r.view.owner != owner);
        let removed = before - inner.jobs.len();
        drop(inner);
        // 连带删除该 owner 的 settle 转存目录（文件生命周期 = 会话生命周期）。
        if let Some(root) = self
            .spill_root
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            SpillStore::new(&root).remove_owner(owner);
        }
        removed
    }

    /// 订阅 settle 事件（通知接线方，容量 64，滞后丢弃）。
    pub fn subscribe_settled(&self) -> broadcast::Receiver<SettledEvent> {
        self.settled_tx.subscribe()
    }
}

/// 按 id 取记录并校验 owner。
fn record_of<'a>(
    jobs: &'a mut HashMap<JobId, JobRecord>,
    id: JobId,
    owner: &SessionId,
) -> Result<&'a mut JobRecord, JobError> {
    let record = jobs.get_mut(&id).ok_or(JobError::Unknown(id))?;
    if &record.view.owner != owner {
        return Err(JobError::OwnerMismatch(id));
    }
    Ok(record)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
