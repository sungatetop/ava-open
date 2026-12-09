//! butler worker 台账（设计 §5.2.2 / §5.3 / §5.3.1）。
//!
//! 职责：派发会话的**指针与摘要投影**（status/title/digest），持久化于
//! `<AVA_HOME>/butler/roster.json`（tmp+rename 原子写；登录态由调用方传入
//! 用户分区 `UserPartition`，落 `users/<uid>/butler/roster.json`，旧机器级
//! 文件首次读取时搬迁，UX 报告缺陷⑭）。权威分离（D4）：
//! worker 运行时状态真值在其 transcript / `SessionRunHost`，roster 只是
//! 缓存投影——butler 消费信件/被查询时惰性对账，不信任陈旧 status。
//!
//! 并发（对齐 dsh B5）：mutation 走 [`RosterStore::mutate`] 读改写事务，
//! 进程内经路径锁串行化，`revision` 每次事务自增留痕；拒绝在调用方层面
//! 加锁（「虚假的互斥保证比明确 warning 更危险」）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::BUTLER_DIR;

/// roster 存储文件名（`<AVA_HOME>/butler/roster.json`）。
const ROSTER_FILE: &str = "roster.json";

/// 同一立项（`initiative`）下允许同时在跑的子任务数（A3-1 §3.3 硬顶）。
pub(crate) const MAX_INITIATIVE_WORKERS: usize = 5;

/// 派发审批策略（设计 §5.3：`auto|escalate`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    /// 允许 butler 按安全纪律条款代批（§5.6 双层治理）。
    Auto,
    /// 一律升级，由用户在 worker 会话内裁决。
    Escalate,
}

/// worker 生命周期状态（三段式派发 §5.2.2 + 终态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum WorkerStatus {
    /// 预留：session_id 已预生成并登记落盘（flush roster），会话创建未闭合。
    Provisioning,
    /// 准入：会话创建成功，任务尚未投递。
    Queued,
    /// 投递：任务入队成功，worker 运行中。
    Running,
    /// 失败终态（session_id 永不复用）。
    Failed,
    /// 结算终态：run 结束且 butler 已消费结算信件（digest 就位）。
    Settled,
}

impl WorkerStatus {
    /// 终态判定（对账与状态机迁移的共同前提）。
    pub fn is_terminal(self) -> bool {
        matches!(self, WorkerStatus::Failed | WorkerStatus::Settled)
    }
}

/// worker 台账条目（§5.3）：会话指针 + 摘要投影；运行时真值在 transcript（D4）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RosterWorker {
    pub session_id: String,
    /// butler 一句话任务摘要（漏账补登记时退化为会话标题）。
    pub title: String,
    /// 绑定工作空间路径。
    pub workspace: String,
    pub status: WorkerStatus,
    pub approval_policy: ApprovalPolicy,
    pub created_at: String,
    #[serde(default)]
    pub settled_at: Option<String>,
    /// 结束后 butler 写入的结果摘要（供晨报/worker 卡片）。
    #[serde(default)]
    pub digest: Option<String>,
    /// Failed 原因（§5.2.2：`status=Failed(reason)`）。
    #[serde(default)]
    pub fail_reason: Option<String>,
    /// 派发选型（§2.2）：绑定的广场专家 agent_type；`None` = 主智能体。
    #[serde(default)]
    pub agent_type: Option<String>,
    /// 连续未成功结算计数（completed 归零；model_error / max_turns_exceeded /
    /// mark_failed 递增）。A2-3 复盘触发依据（跃迁到 2 投复盘信件）；serde
    /// default 向后兼容存量台账。
    #[serde(default)]
    pub fail_count: u32,
    /// 所属立项（A3-1 目标分解的分组键；`None` = 单次任务，不归立项）。
    ///
    /// 只承载**归属**，不承载状态：立项状态唯一权威是 butler 会话级 goal
    /// （`CreateGoal`），台账只提供「这个 worker 属于哪次立项」的过滤维度。
    #[serde(default)]
    pub initiative: Option<String>,
}

impl RosterWorker {
    /// 派发预留条目（三段式第一步：Provisioning，flush 后才准入）。
    pub fn provisioning(
        session_id: String,
        title: String,
        workspace: String,
        approval_policy: ApprovalPolicy,
        created_at: String,
        agent_type: Option<String>,
        initiative: Option<String>,
    ) -> Self {
        Self {
            session_id,
            title,
            workspace,
            status: WorkerStatus::Provisioning,
            approval_policy,
            created_at,
            settled_at: None,
            digest: None,
            fail_reason: None,
            agent_type,
            fail_count: 0,
            initiative,
        }
    }
}

/// L4 升级条目（SRS FR-8.2 升级队列；M1-③ approval_proxy / 通知消费）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EscalationEntry {
    pub id: String,
    /// 需用户裁决的会话（跳转入口，D12）。
    pub session_id: String,
    /// 机器可路由原因码（对齐 dsh B8）。
    pub reason_code: String,
    /// 展示摘要（哪个会话 + 工具/风险 + 一句话建议）。
    pub summary: String,
    pub created_at: String,
    /// 用户完成裁决（回灌链路置位；只标记不删除，保留审计）。
    #[serde(default)]
    pub resolved: bool,
    /// 已并入心跳简报催办的次数（A1-3；上限 3 次后转为晨报/用户查阅，
    /// 不再逐条催）。
    #[serde(default)]
    pub nudged_count: u32,
}

/// roster.json 持久化结构（§5.3）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RosterFile {
    /// mutation 计数：每次事务自增（dsh B5 CAS 留痕）。
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub workers: Vec<RosterWorker>,
    /// L4 升级队列（持久化）。
    #[serde(default)]
    pub escalations: Vec<EscalationEntry>,
}

/// 重启对账结果（§5.3.1；日志与测试消费）。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ReconcileReport {
    /// 孤儿（roster 有、会话无）修正为 Failed 的 session_id。
    pub orphaned: Vec<String>,
    /// 漏账（会话 parent 指向 butler、roster 无）补登记的 session_id。
    pub adopted: Vec<String>,
}

impl ReconcileReport {
    pub fn is_empty(&self) -> bool {
        self.orphaned.is_empty() && self.adopted.is_empty()
    }
}

/// 进程级写锁表：`roster.json 路径 → 写锁`（同构 `agent_team/store.rs` 的
/// `path_write_lock`：锁跨 store 实例共享，按文件路径分锁）。
fn path_write_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<std::collections::HashMap<PathBuf, Arc<Mutex<()>>>>> =
        OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// worker 台账存储：路径解析 + 读改写事务 + 原子落盘。
#[derive(Debug, Clone)]
pub struct RosterStore {
    path: PathBuf,
    /// 机器级旧路径：分区模式下（登录态）首次 load 时幂等搬迁来源。
    /// 未登录时与 `path` 同位，为 `None`。
    legacy_path: Option<PathBuf>,
}

impl RosterStore {
    /// 显式分区构造：台账落 `<partition>/butler/roster.json`。
    ///
    /// 登录态即 `users/<uid>/butler/roster.json`，未登录回退机器级
    /// `butler/roster.json`。台账引用的 worker/butler 会话 transcript 本就落
    /// 用户分区，机器级台账存在跨用户可见、对账孤儿误判（他会话不在本分区
    /// → 被标 Failed）与立项硬顶跨用户共享三类危害（UX 报告缺陷⑭），分区化
    /// 使台账与其数据对端同域。机器级旧路径仅作一次性搬迁来源（匿名公共根时
    /// 与 `path` 同位，不搬迁）。
    pub fn new_in(partition: &ava_harness::transcript::UserPartition) -> Self {
        let path = partition.root().join(BUTLER_DIR).join(ROSTER_FILE);
        let machine = partition.data_dir().join(BUTLER_DIR).join(ROSTER_FILE);
        Self {
            legacy_path: (machine != path).then_some(machine),
            path,
        }
    }

    /// 读取台账快照（缺失 → 空台账）。投影消费方（晨报/巡检/悬浮窗）用；
    /// mutation 一律走 [`Self::mutate`]。
    pub fn load(&self) -> Result<RosterFile, String> {
        // 一次性搬迁：分区文件缺失且旧机器级文件存在时先搬迁再读。
        if let Some(legacy) = &self.legacy_path {
            if !self.path.exists() && legacy.exists() {
                self.migrate_legacy(legacy);
            }
        }
        if !self.path.exists() {
            return Ok(RosterFile::default());
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|e| format!("读取 {} 失败: {e}", self.path.display()))?;
        serde_json::from_str(&raw).map_err(|e| format!("解析 {} 失败: {e}", self.path.display()))
    }

    /// 旧机器级 roster.json 幂等搬迁进用户分区（tmp+rename 原子复制）。
    ///
    /// 解析失败不搬迁（避免把损坏文件带进分区）；复制而非 rename——旧文件
    /// 可能被运行中心跳/对账的写句柄占用（Windows rename 会 EBUSY），残留
    /// 旧文件无害，分区文件落定后读取不再回落。搬迁失败仅告警，`load` 回退
    /// 空台账。
    fn migrate_legacy(&self, legacy: &Path) {
        let roster = fs::read_to_string(legacy)
            .ok()
            .and_then(|raw| serde_json::from_str::<RosterFile>(&raw).ok());
        let Some(roster) = roster else {
            tracing::warn!(
                from = %legacy.display(),
                "旧机器级 roster.json 读取/解析失败，跳过搬迁（首次读取回退空台账）"
            );
            return;
        };
        let json = match serde_json::to_string_pretty(&roster) {
            Ok(json) => json,
            Err(_) => return,
        };
        if let Some(parent) = self.path.parent() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let tmp = self.path.with_extension("json.tmp");
        if fs::write(&tmp, json)
            .and_then(|()| fs::rename(&tmp, &self.path))
            .is_ok()
        {
            tracing::info!(
                from = %legacy.display(),
                to = %self.path.display(),
                "旧机器级 roster.json 已搬迁进用户分区"
            );
        } else {
            tracing::warn!(
                from = %legacy.display(),
                "旧机器级 roster.json 搬迁失败，本次读取回退空台账"
            );
        }
    }

    /// 读改写事务（mutation 唯一入口）：持进程内路径锁 load → `f` →
    /// revision+1 → tmp+rename 原子写；`f` 返回 `Err` 时不落盘。
    ///
    /// 对齐 dsh B5：调用方不自行加锁；`revision` 自增留痕，快照读经
    /// [`Self::load`] 获取，陈旧投影由对账/信件流转修正（D4）。
    pub fn mutate<T>(
        &self,
        f: impl FnOnce(&mut RosterFile) -> Result<T, String>,
    ) -> Result<T, String> {
        let lock = path_write_lock(&self.path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut roster = self.load()?;
        let out = f(&mut roster)?;
        roster.revision = roster.revision.saturating_add(1);
        self.save(&roster)?;
        Ok(out)
    }

    /// 原子写：tmp + rename（同构 `agent_team/store.rs` 的 `write_json`）。
    fn save(&self, roster: &RosterFile) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let raw =
            serde_json::to_string_pretty(roster).map_err(|e| format!("序列化台账失败: {e}"))?;
        fs::write(&tmp, raw).map_err(|e| format!("写 {} 失败: {e}", tmp.display()))?;
        fs::rename(&tmp, &self.path)
            .map_err(|e| format!("原子替换 {} 失败: {e}", self.path.display()))
    }

    // ---- 三段式派发状态机（§5.2.2；M1-③ 派发工具消费） ----

    /// 预留：登记 Provisioning 条目（session_id 预生成，flush 后才准入）。
    /// 同 id 重复预留报错（session_id 永不复用）。
    ///
    /// 同立项硬顶（A3-1 §3.3）：同一 `initiative` 下**在跑**（非终态）子任务
    /// 已达 [`MAX_INITIATIVE_WORKERS`] 则拒绝——这是目标分解唯一可机械校验的
    /// 护栏，防「一次把子任务全派出去空转」。已结算/已失败的不占额度。
    pub fn provision(&self, worker: RosterWorker) -> Result<(), String> {
        self.mutate(|roster| {
            if roster
                .workers
                .iter()
                .any(|w| w.session_id == worker.session_id)
            {
                return Err(format!(
                    "session {} 已在台账中，不可重复预留（session_id 永不复用）",
                    worker.session_id
                ));
            }
            if let Some(initiative) = &worker.initiative {
                let inflight = roster
                    .workers
                    .iter()
                    .filter(|w| {
                        !w.status.is_terminal()
                            && w.initiative.as_deref() == Some(initiative.as_str())
                    })
                    .count();
                if inflight >= MAX_INITIATIVE_WORKERS {
                    return Err(format!(
                        "同一立项「{initiative}」在跑子任务已达 {MAX_INITIATIVE_WORKERS} 个，\
                         先消费现有结算再拆新子任务"
                    ));
                }
            }
            roster.workers.push(worker);
            Ok(())
        })
    }

    /// 准入：Provisioning → Queued（会话创建成功）。
    pub fn admit(&self, session_id: &str) -> Result<(), String> {
        self.transition(session_id, WorkerStatus::Provisioning, WorkerStatus::Queued)
    }

    /// 投递：Queued → Running（RunInput 入队成功）。Running/Settled 重投幂等
    /// （`send_message_to_session` 对运行中/已结算 worker 续派新任务，§5.2.3）；
    /// Provisioning（未 admit）与终态拒绝。
    pub fn mark_running(&self, session_id: &str) -> Result<(), String> {
        self.mutate(|roster| {
            let w = worker_mut(roster, session_id)?;
            match w.status {
                WorkerStatus::Queued | WorkerStatus::Running | WorkerStatus::Settled => {
                    w.status = WorkerStatus::Running;
                    Ok(())
                }
                other => Err(format!(
                    "session {session_id} 状态 {other:?} 不可投递（三段式未闭合或已终态）"
                )),
            }
        })
    }

    /// 失败：任意非终态 → Failed(reason)；终态不可再迁移。
    pub fn mark_failed(&self, session_id: &str, reason: &str) -> Result<(), String> {
        self.mutate(|roster| {
            let w = worker_mut(roster, session_id)?;
            if w.status.is_terminal() {
                return Err(format!(
                    "session {session_id} 已是终态 {:?}，不可再迁移",
                    w.status
                ));
            }
            w.status = WorkerStatus::Failed;
            w.fail_reason = Some(reason.to_string());
            // 失败计数与结算失败共享语义（A2-3）：投递失败路径同样递增。
            w.fail_count = w.fail_count.saturating_add(1);
            Ok(())
        })
    }

    /// 严格顺序迁移（Provisioning→Queued→Running），非预期当前态报错。
    fn transition(
        &self,
        session_id: &str,
        from: WorkerStatus,
        to: WorkerStatus,
    ) -> Result<(), String> {
        self.mutate(|roster| {
            let w = worker_mut(roster, session_id)?;
            if w.status != from {
                return Err(format!(
                    "session {session_id} 状态为 {:?}，迁移 {from:?}→{to:?} 非法",
                    w.status
                ));
            }
            w.status = to;
            Ok(())
        })
    }

    /// 结算投影：写入结果摘要并转 Settled（Running→Settled；Settled 幂等刷新）。
    pub fn set_digest(
        &self,
        session_id: &str,
        digest: &str,
        settled_at: &str,
    ) -> Result<(), String> {
        self.mutate(|roster| {
            let w = worker_mut(roster, session_id)?;
            match w.status {
                WorkerStatus::Running | WorkerStatus::Settled => {
                    w.status = WorkerStatus::Settled;
                    w.digest = Some(digest.to_string());
                    w.settled_at = Some(settled_at.to_string());
                    Ok(())
                }
                other => Err(format!("session {session_id} 状态 {other:?} 无结算可投影")),
            }
        })
    }

    /// 派发选型投影（§2.2）：记录/清除 worker 绑定的专家 agent_type
    /// （provisioning 预写；`set_agent` 绑定失败回退时清除）。
    pub fn set_agent_type(
        &self,
        session_id: &str,
        agent_type: Option<String>,
    ) -> Result<(), String> {
        self.mutate(|roster| {
            worker_mut(roster, session_id)?.agent_type = agent_type;
            Ok(())
        })
    }

    /// 结算失败计数（A2-3）：成功归零，失败递增并返回新值。仅更新计数，不改
    /// 状态（结算投影 [`Self::set_digest`] 已转 Settled；调用方按返回值在
    /// `== 2` 跃迁点投复盘信件）。
    pub fn settle_fail_count(&self, session_id: &str, succeeded: bool) -> Result<u32, String> {
        self.mutate(|roster| {
            let w = worker_mut(roster, session_id)?;
            if succeeded {
                w.fail_count = 0;
            } else {
                w.fail_count = w.fail_count.saturating_add(1);
            }
            Ok(w.fail_count)
        })
    }

    // ---- 查询（缓存投影；权威在会话，D4） ----

    /// 单条查询。
    pub fn worker(&self, session_id: &str) -> Result<Option<RosterWorker>, String> {
        Ok(self
            .load()?
            .workers
            .into_iter()
            .find(|w| w.session_id == session_id))
    }

    /// 活跃 worker（非终态；晨报/巡检/悬浮窗卡片素材）。
    pub fn active_workers(&self) -> Result<Vec<RosterWorker>, String> {
        Ok(self
            .load()?
            .workers
            .into_iter()
            .filter(|w| !w.status.is_terminal())
            .collect())
    }
}

/// 按 session_id 取条目（可变），不存在报错。
fn worker_mut<'a>(
    roster: &'a mut RosterFile,
    session_id: &str,
) -> Result<&'a mut RosterWorker, String> {
    roster
        .workers
        .iter_mut()
        .find(|w| w.session_id == session_id)
        .ok_or_else(|| format!("session {session_id} 不在台账中"))
}

/// 对账核心（§5.3.1，纯函数；`host.rs` 经 [`RosterStore::mutate`] 调用）：
/// 以会话 meta 快照为权威修正 roster 投影。
///
/// - 孤儿（roster 有、会话无）：非终态 → Failed（含 Provisioning 崩溃窗口——
///   create 未闭合即重启，lazy 语义下会话从未存在）；
/// - 漏账（会话 parent 指向 butler、roster 无）：补登记 Queued（保守初值，
///   approval_policy 保守取 Escalate，真实状态随信件流转修正）；
/// - 存活的非终态条目：保留投影不动（真值在 transcript，D4）。
pub(crate) fn reconcile_impl(
    roster: &mut RosterFile,
    sessions: &HashMap<String, crate::sessions::DelegationSnapshot>,
    butler_id: &str,
) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    for w in roster.workers.iter_mut() {
        if w.status.is_terminal() || sessions.contains_key(&w.session_id) {
            continue;
        }
        w.status = WorkerStatus::Failed;
        w.fail_reason = Some("对账：会话不存在（孤儿修正）".to_string());
        report.orphaned.push(w.session_id.clone());
    }
    for (id, snap) in sessions {
        if snap.parent_session_id.as_deref() != Some(butler_id)
            || roster.workers.iter().any(|w| &w.session_id == id)
        {
            continue;
        }
        roster.workers.push(RosterWorker {
            session_id: id.clone(),
            title: snap.title.clone(),
            workspace: snap.workspace_path.clone(),
            status: WorkerStatus::Queued,
            approval_policy: ApprovalPolicy::Escalate,
            created_at: snap.updated_at.clone(),
            settled_at: None,
            digest: None,
            fail_reason: None,
            agent_type: None,
            fail_count: 0,
            // 对账补登记无法还原立项归属（会话侧不存 initiative）。
            initiative: None,
        });
        report.adopted.push(id.clone());
    }
    report
}

#[cfg(test)]
#[path = "roster_tests.rs"]
mod tests;
