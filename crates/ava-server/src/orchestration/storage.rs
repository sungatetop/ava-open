//! 智能体编排存储层。
//!
//! 编排会话作为**非消息结构化数据**落盘到数据目录 `projects/<project-dir>/orchestration/`：
//! - `<sessionId>.json`：会话**定义态**（图结构 + 会话级状态），支持编辑保存；
//! - `<sessionId>.workspace/`：会话独立物理隔离工作空间（Agent 节点会话与文件产物）；
//! - `<sessionId>/runs/<runId>/`：运行历史三件套（对齐 ava-workflow 目录约定）——
//!   `graph.json`（本次运行的图快照）+ `journal.jsonl`（节点事件 append-only）+
//!   `state.json`（运行态终态），保留最近 50 个 run（GC）。
//!
//! JSON 写入采用「写临时文件 + rename」原子写；写入经 `Arc<Mutex>` 串行化避免竞态。
//!
//! 会话按创建时的激活工作区落盘；读取/删除经 `find_session_file` 跨工作区定位
//! （`projects/*/orchestration/{id}.json`），避免工作区切换后旧会话不可达。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ava_harness::transcript::UserPartition;

use super::model::{
    OrchestrationGraph, OrchestrationSession, PublishedSnapshot, RunJournalEvent, RunState,
    RunSummary, SessionSummary, VersionSummary,
};

/// 编排元数据根目录名（数据目录 projects/<project-dir>/ 下）。
const ORCHESTRATION_DIR: &str = "orchestration";

/// 运行历史目录名（会话目录下）：`orchestration/<id>/runs/<runId>/`。
const RUNS_DIR: &str = "runs";

/// 运行三件套文件名。
const RUN_GRAPH_FILE: &str = "graph.json";
const RUN_JOURNAL_FILE: &str = "journal.jsonl";
const RUN_STATE_FILE: &str = "state.json";

/// 发布快照文件名：`orchestration/<id>/published.json`（与 runs/ 同级，
/// remove_session 递归删除 `<id>/` 时天然联动清理；不放根目录避免被
/// `list_sessions` 的 `*.json` 扫描误读为会话）。
const PUBLISHED_FILE: &str = "published.json";

/// 版本历史目录名：`orchestration/<id>/versions/<version>.json`（每次发布
/// 追加一份不可变快照，published.json 退化为「最新指针」）。
const VERSIONS_DIR: &str = "versions";

/// 运行历史保留数（GC 与 ava-workflow 对齐）。
pub const RUN_KEEP: usize = 50;

/// 版本历史保留数（超出 GC 最旧版本，对齐 run GC 风格）。
pub const VERSION_KEEP: usize = 20;

/// 编排存储：路径解析 + 会话 JSON 读写 + 列表索引。
#[derive(Clone)]
pub struct OrchestrationStore {
    /// 编排根目录（`<data>/projects/<project-dir>/orchestration/`）。
    orchestration_root: PathBuf,
    /// 写锁：序列化 JSON 写入。
    write_lock: Arc<Mutex<()>>,
}

impl OrchestrationStore {
    /// 存储分区由调用方显式传入（登录态落用户分区，未登录落公共根），
    /// 编排根随之派生（`<分区根>/projects/<project-dir>/orchestration/`）。
    pub fn new(partition: &UserPartition, workspace_root: PathBuf) -> Self {
        let project_dir = ava_harness::transcript::project_dir_for(&workspace_root);
        Self {
            orchestration_root: partition
                .projects()
                .join(project_dir)
                .join(ORCHESTRATION_DIR),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    /// 以既有编排根目录构造（跨工作区定位后复用同一 store 语义读写）。
    pub fn with_root(orchestration_root: PathBuf) -> Self {
        Self {
            orchestration_root,
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    // ---- 路径解析 ----

    /// 编排根目录。
    pub fn orchestration_root(&self) -> PathBuf {
        self.orchestration_root.clone()
    }

    /// 会话 JSON 路径：`<root>/<sessionId>.json`。
    pub fn session_path(&self, session_id: &str) -> PathBuf {
        self.orchestration_root.join(format!("{session_id}.json"))
    }

    /// 会话独立工作空间：`<root>/<sessionId>.workspace/`。
    pub fn workspace_path(&self, session_id: &str) -> PathBuf {
        self.orchestration_root
            .join(format!("{session_id}.workspace"))
    }

    /// 会话运行历史根目录：`<root>/<sessionId>/runs/`。
    fn runs_root(&self, session_id: &str) -> PathBuf {
        self.orchestration_root.join(session_id).join(RUNS_DIR)
    }

    /// 单次运行目录：`<root>/<sessionId>/runs/<runId>/`。
    fn run_dir(&self, session_id: &str, run_id: &str) -> PathBuf {
        self.runs_root(session_id).join(run_id)
    }

    // ---- 运行历史三件套（graph.json / journal.jsonl / state.json） ----

    /// 创建运行目录并写入本次运行的图快照（graph.json），随后 GC 旧 run。
    pub fn create_run(
        &self,
        session_id: &str,
        run_id: &str,
        graph: &OrchestrationGraph,
    ) -> Result<(), String> {
        let dir = self.run_dir(session_id, run_id);
        fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
        write_json(&dir.join(RUN_GRAPH_FILE), graph)?;
        self.gc_runs(session_id, RUN_KEEP);
        Ok(())
    }

    /// 追加一条 journal 事件（append-only JSONL）。
    pub fn append_journal(
        &self,
        session_id: &str,
        run_id: &str,
        event: &RunJournalEvent,
    ) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.run_dir(session_id, run_id).join(RUN_JOURNAL_FILE);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
        let mut line = line;
        line.push('\n');
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("打开 {} 失败: {e}", path.display()))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("追加 {} 失败: {e}", path.display()))
    }

    /// 读取 journal 全量（按行解析，坏行跳过）。
    pub fn read_journal(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Vec<RunJournalEvent>, String> {
        let path = self.run_dir(session_id, run_id).join(RUN_JOURNAL_FILE);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw =
            fs::read_to_string(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        Ok(raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect())
    }

    /// 保存运行态（state.json，原子写）。
    pub fn save_run_state(
        &self,
        session_id: &str,
        run_id: &str,
        state: &RunState,
    ) -> Result<(), String> {
        let dir = self.run_dir(session_id, run_id);
        fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
        write_json(&dir.join(RUN_STATE_FILE), state)
    }

    /// 读取运行态（不存在返回 None）。
    pub fn load_run_state(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Option<RunState>, String> {
        let path = self.run_dir(session_id, run_id).join(RUN_STATE_FILE);
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    /// 读取运行目录的图快照（graph.json，run 启动时定格）：HITL 续跑以此为
    /// 执行图 override，保证 draft/invoke（发布快照）两种来源的恢复一致性。
    pub fn load_run_graph(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Option<OrchestrationGraph>, String> {
        let path = self.run_dir(session_id, run_id).join(RUN_GRAPH_FILE);
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    /// 最近一次运行的 run id（按目录修改时间；无运行历史返回 None）。
    pub fn latest_run_id(&self, session_id: &str) -> Option<String> {
        let mut runs = self.list_run_dirs(session_id);
        runs.sort_by_key(|(_, mtime)| *mtime);
        runs.last().map(|(id, _)| id.clone())
    }

    /// 列出运行摘要（按开始时间倒序，来自各 run 的 state.json）。
    pub fn list_runs(&self, session_id: &str) -> Vec<RunSummary> {
        let mut summaries = Vec::new();
        for (run_id, _) in self.list_run_dirs(session_id) {
            if let Ok(Some(state)) = self.load_run_state(session_id, &run_id) {
                summaries.push(RunSummary {
                    run_id,
                    status: state.status,
                    started_at: state.started_at,
                    finished_at: state.finished_at,
                    usage: state.usage,
                });
            }
        }
        summaries.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        summaries
    }

    /// 扫描运行目录（run_id + 修改时间）。
    fn list_run_dirs(&self, session_id: &str) -> Vec<(String, std::time::SystemTime)> {
        let root = self.runs_root(session_id);
        let Ok(entries) = fs::read_dir(&root) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| {
                let mtime = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(std::time::UNIX_EPOCH);
                (e.file_name().to_string_lossy().to_string(), mtime)
            })
            .collect()
    }

    /// GC：仅保留最近 `keep` 个 run（按目录修改时间）。
    fn gc_runs(&self, session_id: &str, keep: usize) {
        let mut runs = self.list_run_dirs(session_id);
        if runs.len() <= keep {
            return;
        }
        runs.sort_by_key(|(_, mtime)| *mtime);
        let stale = runs.len() - keep;
        for (run_id, _) in runs.into_iter().take(stale) {
            let dir = self.run_dir(session_id, &run_id);
            if let Err(e) = fs::remove_dir_all(&dir) {
                tracing::warn!(run_id = %run_id, error = %e, "清理旧运行目录失败");
            }
        }
    }

    // ---- 发布快照（published.json） ----

    /// 发布快照路径：`<root>/<sessionId>/published.json`。
    fn published_path(&self, session_id: &str) -> PathBuf {
        self.orchestration_root
            .join(session_id)
            .join(PUBLISHED_FILE)
    }

    /// 保存发布快照（原子写；不可变快照，invoke 只读消费）。
    pub fn save_published(
        &self,
        session_id: &str,
        snapshot: &PublishedSnapshot,
    ) -> Result<(), String> {
        write_json(&self.published_path(session_id), snapshot)
    }

    /// 读取发布快照（未发布返回 None）。
    pub fn load_published(&self, session_id: &str) -> Result<Option<PublishedSnapshot>, String> {
        let path = self.published_path(session_id);
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    /// 下架发布（删除快照文件；未发布时幂等成功）。
    pub fn remove_published(&self, session_id: &str) -> Result<(), String> {
        let path = self.published_path(session_id);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("删除 {} 失败: {e}", path.display()))?;
        }
        Ok(())
    }

    // ---- 版本历史（versions/<version>.json） ----

    /// 版本快照路径：`<root>/<sessionId>/versions/<version>.json`。
    fn version_path(&self, session_id: &str, version: u32) -> PathBuf {
        self.orchestration_root
            .join(session_id)
            .join(VERSIONS_DIR)
            .join(format!("{version}.json"))
    }

    /// 保存版本快照（原子写）并 GC 旧版本（保留最近 [`VERSION_KEEP`] 版）。
    ///
    /// 每次 publish 调用：`versions/<v>.json` 追加历史副本，
    /// `published.json` 仍由 save_published 写最新指针，二者同版本号。
    pub fn save_version(
        &self,
        session_id: &str,
        snapshot: &PublishedSnapshot,
    ) -> Result<(), String> {
        let dir = self.orchestration_root.join(session_id).join(VERSIONS_DIR);
        fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
        write_json(
            &self.version_path(session_id, snapshot.publish.version),
            snapshot,
        )?;
        self.gc_versions(session_id);
        Ok(())
    }

    /// 列出版本历史（version 倒序；快照损坏的版本跳过）。
    pub fn list_versions(&self, session_id: &str) -> Vec<VersionSummary> {
        let dir = self.orchestration_root.join(session_id).join(VERSIONS_DIR);
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut versions: Vec<VersionSummary> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("json") {
                    return None;
                }
                let snapshot: PublishedSnapshot = read_json(&path).ok()?;
                Some(VersionSummary {
                    node_count: snapshot.graph.nodes.len(),
                    edge_count: snapshot.graph.edges.len(),
                    publish: snapshot.publish,
                })
            })
            .collect();
        versions.sort_by_key(|v| std::cmp::Reverse(v.publish.version));
        versions
    }

    /// 读取指定版本快照（不存在返回 None）。
    pub fn load_version(
        &self,
        session_id: &str,
        version: u32,
    ) -> Result<Option<PublishedSnapshot>, String> {
        let path = self.version_path(session_id, version);
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    /// GC：仅保留最近 [`VERSION_KEEP`] 版（按版本号，删最旧）。
    fn gc_versions(&self, session_id: &str) {
        let dir = self.orchestration_root.join(session_id).join(VERSIONS_DIR);
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let mut versions: Vec<(u32, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let stem = path.file_stem()?.to_str()?;
                stem.parse::<u32>().ok().map(|v| (v, path))
            })
            .collect();
        if versions.len() <= VERSION_KEEP {
            return;
        }
        versions.sort_by_key(|(v, _)| *v);
        let stale = versions.len() - VERSION_KEEP;
        for (_, path) in versions.into_iter().take(stale) {
            if let Err(e) = fs::remove_file(&path) {
                tracing::warn!(path = %path.display(), error = %e, "清理旧版本快照失败");
            }
        }
    }

    // ---- 读写 ----

    /// 读取编排会话（不存在返回 None）。
    pub fn load_session(&self, session_id: &str) -> Result<Option<OrchestrationSession>, String> {
        let path = self.session_path(session_id);
        if !path.exists() {
            return Ok(None);
        }
        read_json(&path).map(Some)
    }

    /// 保存编排会话（原子写）。
    pub fn save_session(&self, session: &OrchestrationSession) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_json(&self.session_path(&session.id), session)
    }

    /// 删除编排会话 JSON、独立工作空间与运行历史（递归）。
    pub fn remove_session(&self, session_id: &str) -> Result<(), String> {
        let path = self.session_path(session_id);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("删除 {} 失败: {e}", path.display()))?;
        }
        let ws = self.workspace_path(session_id);
        if ws.exists() {
            fs::remove_dir_all(&ws).map_err(|e| format!("删除 {} 失败: {e}", ws.display()))?;
        }
        let runs = self.orchestration_root.join(session_id);
        if runs.exists() {
            fs::remove_dir_all(&runs).map_err(|e| format!("删除 {} 失败: {e}", runs.display()))?;
        }
        Ok(())
    }

    /// 列出全部编排会话摘要（扫描目录内 `*.json`，按 updated_at 倒序）。
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let root = self.orchestration_root();
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut summaries = Vec::new();
        let entries =
            fs::read_dir(&root).map_err(|e| format!("读取 {} 失败: {e}", root.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(session) = read_json::<OrchestrationSession>(&path) {
                summaries.push(SessionSummary::from(&session));
            }
        }
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(summaries)
    }

    /// 创建会话独立工作空间目录（幂等）。
    pub fn ensure_workspace(&self, session_id: &str) -> Result<PathBuf, String> {
        let dir = self.workspace_path(session_id);
        fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
        Ok(dir)
    }

    /// 修复遗留的 Interrupted 状态（进程重启后 Running → Interrupted）。
    pub fn reconcile_running(&self) {
        let root = self.orchestration_root();
        let Ok(entries) = fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(mut session) = read_json::<OrchestrationSession>(&path) {
                if session.status == super::model::SessionStatus::Running {
                    session.status = super::model::SessionStatus::Interrupted;
                    let _ = self.save_session(&session);
                }
            }
        }
    }
}

/// 跨工作区查找编排会话文件：`<分区>/projects/*/orchestration/{id}.json`。
///
/// 返回会话文件绝对路径；不存在返回 None。对齐 `sessions.rs` 的
/// `find_session_path`（JSONL 跨项目查找）语义；根经用户分区感知解析。
pub fn find_session_file(partition: &UserPartition, session_id: &str) -> Option<PathBuf> {
    let projects = partition.projects();
    let entries = fs::read_dir(&projects).ok()?;
    for dir in entries.flatten() {
        let p = dir
            .path()
            .join(ORCHESTRATION_DIR)
            .join(format!("{session_id}.json"));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// 读取 JSON 文件并反序列化。
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析 {} 失败: {e}", path.display()))
}

/// 原子写 JSON：写临时文件后 rename 覆盖。
fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| format!("写 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("原子替换 {} 失败: {e}", path.display()))
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
