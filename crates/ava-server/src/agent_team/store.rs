//! 智能体团队存储层。
//!
//! 负责团队元数据（JSON）与消息流（JSONL）的落盘与读取：
//! - 团队元数据存放于**用户分区** `<partition>/teams/<teamId>/`（ADR-008：按登录
//!   用户隔离，公共根分区即 `<data>/teams/`）。
//! - 团队**权威会话**用独立的 `TeamSession` 模型（`team_sessions.jsonl`），与常规会话
//!   隔离；**成员独立会话**复用 `ava_harness::transcript::Session`（`members/<memberId>.jsonl`）。
//! - 团队**公共工作空间**（文件产物）落在团队归属工作区 `.teams/<teamId>/`，
//!   全体成员共享，随仓库、不进数据目录。归属工作区随团队记录（`TeamDef::workspace_path`），
//!   旧数据回退当前激活工作区。
//!
//! 所有 `*.json` 采用「写临时文件 + rename」原子写；`*.jsonl` 采用 append 追加写。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ava_harness::transcript::Session;

use super::team_session::TeamSession;

use super::model::{
    TeamConsensus, TeamDef, TeamIndex, TeamState, TeamStatus, TeamSummary, TeamTasks, WorkdirMode,
};

/// 团队元数据根目录名（分区根下）。
pub(crate) const TEAMS_DIR: &str = "teams";
/// 团队工作空间根目录名（工作区下）。
pub(crate) const TEAMS_WORKSPACE_DIR: &str = ".teams";

/// 进程级写锁表：`文件路径 → 写锁`。
///
/// 锁必须跨 `AgentTeamStore` 实例共享——`AgentTeamService::store()` 每次调用都
/// 新建 store，若锁随实例创建，则 service 层（`link_task_to_todo` / `export_task`）
/// 与 runtime 层（`save_state`）会各持一把锁，同一 `tasks.json` 仍可能被并发覆盖。
/// 按文件路径分锁而非全局单锁：不同团队/不同文件的写互不阻塞。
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

/// 团队存储：路径解析 + 元数据读写。
///
/// 线程安全：JSON 写入经进程级路径锁序列化 + 原子 rename，避免并发写竞态。
/// `Clone` 用于把同一 store 共享给多个团队工具（`team_task_*` / `consensus_*`）。
#[derive(Clone)]
pub struct AgentTeamStore {
    /// 分区根（`<data>/users/<uid>/` 或公共根 `<data>/`，见 [`UserPartition::root`]）。
    partition_root: PathBuf,
    /// 主工作区（团队创建时绑定的 workspace_root，用于派生 project-dir）。
    workspace_root: PathBuf,
    /// 当前激活工作区（团队公共工作空间根）。
    active_workspace: PathBuf,
}

impl AgentTeamStore {
    /// `partition_root` 为 [`UserPartition::root`]（团队元数据按用户分区派生，
    /// 见 ADR-008）；公共根分区即 `<data>/`，团队落 `<data>/teams/`。
    pub fn new(partition_root: PathBuf, workspace_root: PathBuf, active_workspace: PathBuf) -> Self {
        Self {
            partition_root,
            workspace_root,
            active_workspace,
        }
    }

    // ---- 路径解析 ----

    /// 团队元数据根目录：`<partition>/teams/<teamId>/`。
    pub fn team_dir(&self, team_id: &str) -> PathBuf {
        self.teams_root().join(team_id)
    }

    /// 团队列表索引路径：`<partition>/teams/teams.json`。
    fn teams_index_path(&self) -> PathBuf {
        self.teams_root().join("teams.json")
    }

    /// 团队元数据根：`<partition>/teams/`（按用户分区派生，ADR-008）。
    ///
    /// 团队归属工作区记在 `TeamDef::workspace_path`，仅决定其公共工作空间
    /// （`<workspace>/.teams/<teamId>/`）位置；元数据本身随登录用户隔离。
    fn teams_root(&self) -> PathBuf {
        self.partition_root.join(TEAMS_DIR)
    }

    /// 项目数据目录：`<分区>/projects/<project-dir>/`（成员会话 sidechain 反查与
    /// 消息投影的 `item_to_message` 参数；分区由调用方按座位显式传入）。
    pub fn project_dir(&self, partition: &ava_harness::transcript::UserPartition) -> PathBuf {
        let project_dir = ava_harness::transcript::project_dir_for(&self.workspace_root);
        partition.projects().join(project_dir)
    }

    /// 团队定义路径。
    pub fn team_def_path(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("team.json")
    }

    /// 运行状态路径。
    pub fn state_path(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("state.json")
    }

    /// 任务看板路径。
    pub fn tasks_path(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("tasks.json")
    }

    /// 共识路径。
    pub fn consensus_path(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("consensus.json")
    }

    /// 成员会话 store 目录：`<team_dir>/members/`。
    pub fn members_dir(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("members")
    }

    /// 团队工作空间根：`<active_ws>/.teams/<teamId>/`（全体成员共享）。
    pub fn team_workspace_dir(&self, team_id: &str) -> PathBuf {
        self.team_workspace_dir_in(&self.active_workspace, team_id)
    }

    /// 指定工作区下的团队工作空间根：`<workspace>/.teams/<teamId>/`。
    ///
    /// 团队归属工作区随 `TeamDef::workspace_path` 记录，调用方按团队记录传入。
    pub fn team_workspace_dir_in(&self, workspace: &Path, team_id: &str) -> PathBuf {
        workspace.join(TEAMS_WORKSPACE_DIR).join(team_id)
    }

    /// 按工作目录模式解析团队工作空间根（ADR-013 D3）。
    ///
    /// - `TeamsSubdir`：`<workspace>/.teams/<teamId>/`（隔离，缺省）；
    /// - `WorkspaceRoot`：`<workspace>` 本身（团队直接作用于项目根，不建子目录）。
    pub fn team_workspace_dir_for(
        &self,
        workspace: &Path,
        team_id: &str,
        mode: WorkdirMode,
    ) -> PathBuf {
        match mode {
            WorkdirMode::TeamsSubdir => self.team_workspace_dir_in(workspace, team_id),
            WorkdirMode::WorkspaceRoot => workspace.to_path_buf(),
        }
    }

    // ---- 团队定义 / 状态 / 任务 / 共识 ----

    pub fn load_team(&self, team_id: &str) -> Result<TeamDef, String> {
        read_json(&self.team_def_path(team_id))
    }

    pub fn save_team(&self, team: &TeamDef) -> Result<(), String> {
        let path = self.team_def_path(team.team_id.as_str());
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_json(&path, team)
    }

    pub fn load_state(&self, team_id: &str) -> Result<TeamState, String> {
        read_json(&self.state_path(team_id))
    }

    pub fn save_state(&self, state: &TeamState) -> Result<(), String> {
        let path = self.state_path(state.team_id.as_str());
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_json(&path, state)
    }

    pub fn load_tasks(&self, team_id: &str) -> Result<TeamTasks, String> {
        read_json(&self.tasks_path(team_id))
    }

    pub fn save_tasks(&self, tasks: &TeamTasks) -> Result<(), String> {
        let path = self.tasks_path(tasks.team_id.as_str());
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_json(&path, tasks)
    }

    pub fn load_consensus(&self, team_id: &str) -> Result<TeamConsensus, String> {
        read_json(&self.consensus_path(team_id))
    }

    pub fn save_consensus(&self, consensus: &TeamConsensus) -> Result<(), String> {
        let path = self.consensus_path(consensus.team_id.as_str());
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_json(&path, consensus)
    }

    // ---- 读改写事务（并行成员同时变更任务板/共识不丢更新） ----

    /// 任务看板读改写事务：持同一路径锁完成 load → `f` → save，使
    /// 「读-改-写」序列对其他写方原子（单纯的 load/save 只保护单次写入，
    /// 序列间隙内他人写入会被本序列的 save 覆盖）。`f` 返回 `Err` 时不落盘。
    ///
    /// `tasks.json` 缺失时以 [`TeamTasks::empty`] 起始（与工具层原
    /// `unwrap_or_else` 语义一致）。
    pub fn mutate_tasks<T>(
        &self,
        team_id: &str,
        f: impl FnOnce(&mut TeamTasks) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self.tasks_path(team_id);
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut tasks = self
            .load_tasks(team_id)
            .unwrap_or_else(|_| TeamTasks::empty(team_id));
        let out = f(&mut tasks)?;
        write_json(&path, &tasks)?;
        Ok(out)
    }

    /// 共识读改写事务：语义同 [`AgentTeamStore::mutate_tasks`]（作用于 `consensus.json`）。
    pub fn mutate_consensus<T>(
        &self,
        team_id: &str,
        f: impl FnOnce(&mut TeamConsensus) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self.consensus_path(team_id);
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut consensus = self
            .load_consensus(team_id)
            .unwrap_or_else(|_| TeamConsensus::empty(team_id));
        let out = f(&mut consensus)?;
        write_json(&path, &consensus)?;
        Ok(out)
    }

    // ---- 团队列表索引 ----

    pub fn list_teams(&self) -> Result<Vec<TeamSummary>, String> {
        let path = self.teams_index_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        Ok(read_json::<TeamIndex>(&path)?.teams)
    }

    /// 团队列表（后端真分页）：可选 `search` 按 name/topic 大小写不敏感过滤
    /// （先行过滤，`total` 为过滤后总数），再按创建时间降序（新团队在前）
    /// 稳定排序取窗，`limit = None` 返回全部。返回 `(当页摘要, 总数)`。
    pub fn list_teams_paged(
        &self,
        offset: usize,
        limit: Option<usize>,
        search: Option<&str>,
    ) -> Result<(Vec<TeamSummary>, usize), String> {
        let mut teams = self.list_teams()?;
        if let Some(term) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let needle = term.to_lowercase();
            teams.retain(|t| {
                t.name.to_lowercase().contains(&needle) || t.topic.to_lowercase().contains(&needle)
            });
        }
        // created_at 为毫秒时间戳字符串，解析为数值比较（非时间戳格式回退 0）；
        // 同时间戳以 team_id 决胜，保证分页窗口稳定。
        teams.sort_by(|a, b| {
            let a_key = a.created_at.parse::<u64>().unwrap_or(0);
            let b_key = b.created_at.parse::<u64>().unwrap_or(0);
            b_key.cmp(&a_key).then_with(|| a.team_id.cmp(&b.team_id))
        });
        let total = teams.len();
        let page = teams
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(total))
            .collect();
        Ok((page, total))
    }

    pub fn upsert_summary(&self, summary: &TeamSummary) -> Result<(), String> {
        let path = self.teams_index_path();
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut index = if path.exists() {
            read_json::<TeamIndex>(&path).unwrap_or_default()
        } else {
            TeamIndex::default()
        };
        if let Some(existing) = index
            .teams
            .iter_mut()
            .find(|t| t.team_id == summary.team_id)
        {
            *existing = summary.clone();
        } else {
            index.teams.push(summary.clone());
        }
        write_json(&path, &index)
    }

    pub fn remove_summary(&self, team_id: &str) -> Result<(), String> {
        let path = self.teams_index_path();
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !path.exists() {
            return Ok(());
        }
        let mut index = read_json::<TeamIndex>(&path).unwrap_or_default();
        index.teams.retain(|t| t.team_id != team_id);
        write_json(&path, &index)
    }

    /// 仅更新列表索引中指定团队的运行状态（状态变化时同步 `teams.json`，
    /// 使列表/侧栏无需重新加载详情即可读到最新状态）。
    pub fn update_summary_status(&self, team_id: &str, status: TeamStatus) -> Result<(), String> {
        let path = self.teams_index_path();
        let lock = path_write_lock(&path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !path.exists() {
            return Ok(());
        }
        let mut index = read_json::<TeamIndex>(&path).unwrap_or_default();
        let Some(summary) = index.teams.iter_mut().find(|t| t.team_id == team_id) else {
            return Ok(());
        };
        summary.status = status;
        write_json(&path, &index)
    }

    // ---- 会话（消息流） ----

    /// 团队级权威会话路径：`<team_dir>/team_sessions.jsonl`。
    ///
    /// 作为团队会话的**权威流**，持久化所有成员输出 + 上帝视角 + 系统事件（带 member_id），
    /// 可重放恢复。与成员独立会话（`members/<memberId>.jsonl`）互补。
    pub fn team_session_path(&self, team_id: &str) -> PathBuf {
        self.team_dir(team_id).join("team_sessions.jsonl")
    }

    /// 加载或创建团队权威会话（固定文件 `team_sessions.jsonl`）。
    ///
    /// 使用**独立的团队会话模型**（`TeamSession`），不复用常规 `ava_harness::transcript::Session`，
    /// 避免与常规会话混淆。已存在则恢复全部历史；否则返回空历史。
    pub fn team_session(&self, team_id: &str) -> Result<TeamSession, String> {
        TeamSession::load_or_create(&self.team_session_path(team_id))
    }

    /// 成员级会话（`members/<memberId>.jsonl`）。
    ///
    /// 显式指定 store_dir = `members/`，落盘到 `members/<sessionId>.jsonl`。
    /// 注意：成员会话文件名由 `Session` 生成的 session_id 决定，需由调用方维护
    /// 成员 id ↔ session_id 的映射（见 `TeamRuntime`）。
    pub fn start_member_session(
        &self,
        team_id: &str,
        member_workspace: &Path,
    ) -> Result<Session, String> {
        Session::start(&self.members_dir(team_id), member_workspace).map_err(|e| e.to_string())
    }

    // ---- 目录创建 ----

    /// 创建团队元数据目录结构（幂等）。
    pub fn ensure_team_dirs(&self, team_id: &str) -> Result<(), String> {
        fs::create_dir_all(self.team_dir(team_id)).map_err(|e| e.to_string())?;
        fs::create_dir_all(self.members_dir(team_id)).map_err(|e| e.to_string())
    }

    /// 创建团队公共工作空间（标准子目录 `logs/` `artifacts/` `data/`，幂等）。
    ///
    /// 全体成员共享同一工作空间根，通过共享文件协作。`workspace_root` 模式下
    /// 工作空间根即项目工作区本身：不建 `.teams/<teamId>/` 子目录，也不在项目
    /// 根下强建 `logs/artifacts/data`（避免污染用户项目结构），仅确保根存在。
    pub fn ensure_team_workspace(
        &self,
        team_id: &str,
        mode: WorkdirMode,
    ) -> Result<PathBuf, String> {
        let dir = self.team_workspace_dir_for(&self.active_workspace, team_id, mode);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        if mode == WorkdirMode::TeamsSubdir {
            for subdir in ["logs", "artifacts", "data"] {
                fs::create_dir_all(dir.join(subdir)).map_err(|e| e.to_string())?;
            }
        }
        Ok(dir)
    }

    /// 删除团队元数据目录（递归）。
    pub fn remove_team_dir(&self, team_id: &str) -> Result<(), String> {
        let dir = self.team_dir(team_id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// 读取 JSON 文件并反序列化。
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析 {} 失败: {e}", path.display()))
}

/// 原子写 JSON：写临时文件后 rename 覆盖。
pub(crate) fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| format!("写 {} 失败: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("原子替换 {} 失败: {e}", path.display()))
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
