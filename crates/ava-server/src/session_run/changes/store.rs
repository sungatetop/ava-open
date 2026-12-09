//! 产物摘要存储：以 `(session_id, seq)` 键持有每轮摘要与逐文件 diff，按
//! 会话容量淘汰最旧记录；会话删除时清空。内存为权威，落盘为 sidecar 镜像
//! （Phase 4，[`super::persist`]）：记录时由 recorder append 到
//! `<data_dir>/projects/<project-dir>/changes/<sessionId>.jsonl`，读端点经
//! [`ChangesStore::ensure_loaded`] 懒加载回灌——server 重启后历史轮次的
//! 产物卡片仍可读（不 404）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use super::snapshot::WorkspaceFileDiff;

/// 每会话默认保留的最大记录数（超出淘汰最旧；可经运行配置覆盖）。
const DEFAULT_MAX_RECORDS_PER_SESSION: usize = 20;

/// 摘要默认文件数上限（超出仅计数不展开，对齐 dsh `maxFiles` 语义）。
const DEFAULT_MAX_FILES: usize = 50;

/// 改动摘要限额（运行配置 `settings.json` 的 `changes` 分节可覆盖；P3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangesLimits {
    /// 摘要最多列出的文件数（超出仅计数，`total` 仍为完整数）。
    pub max_files: usize,
    /// 每会话保留的最大轮次记录数（超出淘汰最旧）。
    pub max_records_per_session: usize,
}

impl Default for ChangesLimits {
    fn default() -> Self {
        Self {
            max_files: DEFAULT_MAX_FILES,
            max_records_per_session: DEFAULT_MAX_RECORDS_PER_SESSION,
        }
    }
}

/// 单文件变更类型（P3.1）：wire 向后兼容的新增字段，旧前端忽略未知字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    /// 本轮新建。
    Added,
    /// 内容变化。
    Modified,
    /// 本轮删除。
    Deleted,
    /// 改名（可含内容变化；[`WorkspaceChangedFile::old_path`] 为原路径）。
    Renamed,
}

/// 一个改动文件的列表项（HTTP 摘要形状，前端契约）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceChangedFile {
    /// 相对会话工作目录的 posix 路径；工作区外为绝对路径。
    pub path: String,
    /// 展示路径：工作区内相对路径、home 下 `~` 缩写，否则绝对路径。
    pub display: String,
    /// 变更类型（git rename 检测 / 执行前后存在性推断）。
    pub status: ChangeStatus,
    /// `renamed` 时的原路径（相对仓库根的 posix 路径）；其余缺省。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub added: u64,
    pub deleted: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oversized: bool,
}

/// 一轮 run 的改动摘要（`GET .../changes/{seq}` 响应形状）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceChangesSummary {
    pub seq: u64,
    /// 本轮主输入 user item 的血缘 uuid（与 `turn_start` / `turn_end` 同源，
    /// 前端凭它把卡片归位到对应轮次）。
    pub turn_uuid: String,
    /// display 序排序的改动文件列表（含截断；上限经运行配置 `changes.max_files`，
    /// 见 [`ChangesLimits`]）。
    pub files: Vec<WorkspaceChangedFile>,
    /// 完整改动文件数（含被截断项）。
    pub total: usize,
    pub added: u64,
    pub deleted: u64,
}

/// 一条已记录的轮次改动（摘要 + 与 `summary.files` 对齐的逐文件 diff）；
/// serde 形状即 sidecar JSONL 的单行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub seq: u64,
    pub summary: WorkspaceChangesSummary,
    pub diffs: Vec<WorkspaceFileDiff>,
}

#[derive(Default)]
struct StoreInner {
    /// 每会话 seq 自增计数。
    next_seq: HashMap<String, u64>,
    /// 每会话记录队列（队首最旧）。
    records: HashMap<String, VecDeque<Arc<ChangeRecord>>>,
    /// 已回灌 sidecar 的会话（每会话每进程仅一次，防重复读盘 / 重复合并）。
    loaded: HashSet<String>,
    /// 运行配置限额（装配时经 [`ChangesStore::set_limits`] 注入）。
    limits: ChangesLimits,
}

/// 产物摘要存储（进程内共享；AppState 经 SessionService 暴露给路由）。
pub struct ChangesStore {
    inner: Mutex<StoreInner>,
}

impl Default for ChangesStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ChangesStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StoreInner::default()),
        }
    }

    /// 会话改动历史懒加载回灌（Phase 4）：`sidecar` 为该会话 JSONL 路径
    /// （无法解析时传 `None`，仅登记已加载防重复 miss 读盘）。每会话每进程
    /// 仅执行一次；合并规则——sidecar 内同 `turn_uuid` 取文件序最新一行
    /// （同 turn 覆盖写序），与内存既有记录按 `turn_uuid` / `seq` 去重，
    /// `next_seq` 抬到 max+1（先回灌再记录，避免重启后新记录与 sidecar
    /// 既有 seq 撞号），合并后按容量淘汰最旧。
    pub fn ensure_loaded(&self, session_id: &str, sidecar: Option<&Path>) {
        let mut inner = self.lock();
        if !inner.loaded.insert(session_id.to_string()) {
            return;
        }
        let Some(sidecar) = sidecar else { return };
        // 同 turn 覆盖：文件序（seq 序）后写覆盖先写。
        let mut by_turn: HashMap<String, ChangeRecord> = HashMap::new();
        let mut max_seq = 0u64;
        for record in super::persist::load_records(sidecar) {
            max_seq = max_seq.max(record.seq);
            by_turn.insert(record.summary.turn_uuid.clone(), record);
        }
        let max_records = inner.limits.max_records_per_session;
        let queue = inner.records.entry(session_id.to_string()).or_default();
        let known_turns: HashSet<&str> =
            queue.iter().map(|r| r.summary.turn_uuid.as_str()).collect();
        let known_seqs: HashSet<u64> = queue.iter().map(|r| r.seq).collect();
        let mut merged: Vec<Arc<ChangeRecord>> = by_turn
            .into_values()
            .filter(|r| {
                !known_turns.contains(r.summary.turn_uuid.as_str()) && !known_seqs.contains(&r.seq)
            })
            .map(Arc::new)
            .collect();
        merged.sort_by_key(|r| r.seq);
        queue.extend(merged);
        while queue.len() > max_records {
            queue.pop_front();
        }
        let next = inner.next_seq.entry(session_id.to_string()).or_insert(1);
        *next = (*next).max(max_seq + 1);
    }

    /// 记录一轮改动，返回记录（每会话 seq 自增；调用方以 seq=0 占位构建
    /// summary，此处回填）。同 turn 重复记录按 `turn_uuid` 原位替换既有
    /// 槽位（同 turn 覆盖不占新槽，新 seq 驱动前端重拉）；新 turn 追加队尾，
    /// 超出容量淘汰该会话最旧记录。
    pub(crate) fn record(
        &self,
        session_id: &str,
        mut summary: WorkspaceChangesSummary,
        diffs: Vec<WorkspaceFileDiff>,
    ) -> Arc<ChangeRecord> {
        let mut inner = self.lock();
        let seq = {
            let next = inner.next_seq.entry(session_id.to_string()).or_insert(1);
            let seq = *next;
            *next = seq + 1;
            seq
        };
        summary.seq = seq;
        let record = Arc::new(ChangeRecord {
            seq,
            summary,
            diffs,
        });
        let max_records = inner.limits.max_records_per_session;
        let queue = inner.records.entry(session_id.to_string()).or_default();
        match queue
            .iter_mut()
            .find(|r| r.summary.turn_uuid == record.summary.turn_uuid)
        {
            Some(slot) => *slot = Arc::clone(&record),
            None => {
                queue.push_back(Arc::clone(&record));
                while queue.len() > max_records {
                    queue.pop_front();
                }
            }
        }
        record
    }

    /// 注入运行配置限额（装配时调用一次；后续 `record` / `finish` 生效）。
    pub fn set_limits(&self, limits: ChangesLimits) {
        self.lock().limits = limits;
    }

    /// 当前限额快照（recorder 读取 `max_files`）。
    pub fn limits(&self) -> ChangesLimits {
        self.lock().limits
    }

    /// 一轮的摘要；不存在（未记录 / 已淘汰 / 会话已清空）返回 `None`。
    pub fn summary(&self, session_id: &str, seq: u64) -> Option<WorkspaceChangesSummary> {
        self.lock()
            .records
            .get(session_id)
            .and_then(|queue| queue.iter().find(|r| r.seq == seq))
            .map(|r| r.summary.clone())
    }

    /// 一轮中第 `index` 个文件的对比（与摘要 `files` 对齐）。
    pub fn file_diff(&self, session_id: &str, seq: u64, index: usize) -> Option<WorkspaceFileDiff> {
        self.lock()
            .records
            .get(session_id)
            .and_then(|queue| queue.iter().find(|r| r.seq == seq))
            .and_then(|r| r.diffs.get(index).cloned())
    }

    /// 会话全部轮次摘要（队首最旧；回灌端点数据源——`workspace_changes` 事件
    /// 仅广播不落 transcript，重启后前端凭此登记历史轮次卡片坐标）。
    pub fn summaries(&self, session_id: &str) -> Vec<WorkspaceChangesSummary> {
        self.lock()
            .records
            .get(session_id)
            .map(|queue| queue.iter().map(|r| r.summary.clone()).collect())
            .unwrap_or_default()
    }

    /// 会话删除时清空其全部记录（挂到 sessions 删除流程；连带清 sidecar
    /// 回灌标记——会话 id 不复用，仅为状态一致性）。
    pub fn clear_session(&self, session_id: &str) {
        let mut inner = self.lock();
        inner.next_seq.remove(session_id);
        inner.records.remove(session_id);
        inner.loaded.remove(session_id);
    }

    fn lock(&self) -> MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
