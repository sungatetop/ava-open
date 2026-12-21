//! 智能体团队业务服务（阶段 B：CRUD）。
//!
//! 负责团队的定义/查询/删除，并在创建时完成：
//! - 角色组合校验（覆盖全部成员）。
//! - 团队元数据目录 + 团队公共工作空间目录创建。
//! - 团队定义/状态/列表索引落盘。
//!
//! `active_workspace` 为动态状态，由路由层从 `state.active_workspace()` 读取后传入，
//! 本服务不持有（避免缓存过期）。
//!
//! 团队元数据按**用户分区**隔离（ADR-008）：全部公开方法首参为请求归属的
//! [`UserPartition`]，由路由层从 `Identity` 取得后显式下传。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use ava_harness::transcript::UserPartition;
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};

use super::formation;
use crate::agent_team::model::{
    CoordMode, MemberRole, TeamConsensus, TeamDef, TeamMember, TeamMode, TeamState, TeamStatus,
    TeamSummary, TeamTasks, WorkdirMode,
};
use crate::agent_team::scheduler::{parse_mentions, TeamRuntime};
use crate::agent_team::store::AgentTeamStore;
use crate::agents::AgentManager;
use crate::sessions::{MessageDto, SessionService};
use crate::tasks::{SessionMode, TaskInput, TaskManager, TaskSource};

/// 团队服务：CRUD + 角色校验 + 目录/会话创建 + 运行调度 + 任务关联。
pub struct AgentTeamService {
    workspace_root: PathBuf,
    agents: Arc<AgentManager>,
    /// 主智能体会话服务（供成员引擎装配与事件广播）。
    sessions: Arc<SessionService>,
    /// 自动化任务管理（供团队任务导出到 `user.db.tasks`，阶段 E）。
    tasks: Arc<TaskManager>,
    /// 团队事件广播（team_id → sender），前端 WS 订阅。
    team_broadcast:
        RwLock<HashMap<String, tokio::sync::broadcast::Sender<crate::session_run::SessionEvent>>>,
    /// 运行中的团队（team_id → runtime）。
    ///
    /// `Arc` 包裹以便运行结束的清理任务持有同一张表（drive 收尾时移除自身，
    /// 避免 map 只增不减导致成员句柄与黑板缓存长期驻留）。
    runtimes: Arc<RwLock<HashMap<String, Arc<TeamRuntime>>>>,
    /// 每团队启动互斥：跨越 `TeamRuntime::start` 全程（含成员句柄异步装配），
    /// 防止并发 `start` 均通过幂等检查后产生两个 drive 循环并行驱动同一团队。
    start_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// butler 回流摘要出口（ADR-010 D2）：sink 由 butler 座位装配期注入；
    /// 未注入（butler 未激活 / 测试环境）时 emit 静默丢弃。
    feed: Arc<super::feed::ButlerFeed>,
}

/// 运行时表中**存活运行中**的 team_id 集合（互斥判定的 live 组装，ADR-007 D3）。
fn live_runtime_ids(runtimes: &HashMap<String, Arc<TeamRuntime>>) -> Vec<String> {
    runtimes
        .iter()
        .filter(|(_, rt)| rt.is_running())
        .map(|(id, _)| id.clone())
        .collect()
}

impl AgentTeamService {
    pub fn new(
        workspace_root: PathBuf,
        agents: Arc<AgentManager>,
        sessions: Arc<SessionService>,
        tasks: Arc<TaskManager>,
    ) -> Self {
        Self {
            workspace_root,
            agents,
            sessions,
            tasks,
            team_broadcast: RwLock::new(HashMap::new()),
            runtimes: Arc::new(RwLock::new(HashMap::new())),
            start_locks: Mutex::new(HashMap::new()),
            feed: Arc::new(super::feed::ButlerFeed::default()),
        }
    }

    /// 注入 butler 摘要投递 sink（座位装配期调用，ADR-010 D2；后注覆盖前注）。
    pub fn set_feed_sink(&self, sink: super::feed::FeedSink) {
        self.feed.set_sink(sink);
    }

    /// 构造存储（`partition` 为请求归属用户分区，`active_workspace` 为当前激活工作区）。
    fn store(&self, partition: &UserPartition, active_workspace: &Path) -> AgentTeamStore {
        AgentTeamStore::new(
            partition.root().to_path_buf(),
            self.workspace_root.clone(),
            active_workspace.to_path_buf(),
        )
    }

    /// 校验团队角色组合（覆盖全部成员）。
    ///
    /// 依据协作形态的强制要求返回错误信息；`None` 表示合法。
    fn validate_role_composition(mode: TeamMode, members: &[TeamMember]) -> Option<String> {
        let (need_planner, need_moderator, min_participants) = mode.role_requirements();
        let label = mode.label();
        let has_planner = members.iter().any(|m| m.role == MemberRole::Planner);
        let has_moderator = members.iter().any(|m| m.role == MemberRole::Moderator);
        let participant_count = members
            .iter()
            .filter(|m| m.role == MemberRole::Participant)
            .count();

        if need_planner && !has_planner {
            return Some(format!("{label}形态需要至少 1 名规划者"));
        }
        if need_moderator && !has_moderator {
            return Some(format!("{label}形态需要至少 1 名主持者"));
        }
        if participant_count < min_participants {
            return Some(format!(
                "{label}形态至少需要 {min_participants} 名参与者，当前 {participant_count} 名"
            ));
        }
        None
    }

    /// 团队公共工作空间所属工作区：优先创建时记录的 `workspace_path`（用户可选），
    /// 旧数据（无记录）回退当前激活工作区。
    fn workspace_of<'a>(active_workspace: &'a Path, team: &'a TeamDef) -> &'a Path {
        team.workspace_path
            .as_deref()
            .map(Path::new)
            .unwrap_or(active_workspace)
    }

    /// 创建团队。
    ///
    /// `partition` 为请求归属用户分区（团队元数据落 `<partition>/teams/`）；
    /// `workspace` 为团队归属工作区：路由层缺省传当前激活工作区，用户也可显式指定。
    /// 该值随团队记录（`TeamDef::workspace_path`），决定其公共工作空间
    /// `<workspace>/.teams/<teamId>/` 的位置。
    /// `workdir_mode` 决定公共工作空间是子目录还是工作区根（ADR-013 D3）。
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        partition: &UserPartition,
        workspace: &Path,
        name: String,
        topic: String,
        mode: TeamMode,
        coord_mode: CoordMode,
        members: Vec<TeamMember>,
        max_turns: usize,
        workdir_mode: WorkdirMode,
    ) -> Result<TeamDef, String> {
        if name.trim().is_empty() {
            return Err("团队名称不能为空".into());
        }
        if topic.trim().is_empty() {
            return Err("团队主题不能为空".into());
        }
        if members.is_empty() {
            return Err("团队至少需要一名成员".into());
        }
        if max_turns == 0 {
            return Err("最大轮数必须为正整数".into());
        }
        if let Some(err) = Self::validate_role_composition(mode, &members) {
            return Err(err);
        }

        let store = self.store(partition, workspace);
        let team_id = generate_team_id();
        let created_at = now_string();

        let team = TeamDef {
            team_id: team_id.clone(),
            name,
            topic,
            mode,
            coord_mode,
            members,
            max_turns,
            created_at,
            // 归属工作区落普通路径形态（去除 Windows `\\?\` verbatim 前缀）。
            workspace_path: Some(ava_harness::transcript::strip_verbatim_prefix(
                &workspace.to_string_lossy(),
            )),
            owner_uid: partition.uid().map(str::to_string),
            workdir_mode,
        };

        // 创建目录结构（幂等）；团队公共工作空间按模式分流（workspace_root 不建子目录）。
        store.ensure_team_dirs(&team_id)?;
        store.ensure_team_workspace(&team_id, workdir_mode)?;

        // 团队级权威会话（team_sessions.jsonl）。
        let _team_session = store.team_session(&team_id)?;

        // 落盘定义 + 初始状态 + 索引。
        store.save_team(&team)?;
        let state = TeamState {
            team_id: team_id.clone(),
            status: TeamStatus::Idle,
            turn: 0,
            active_member: None,
            session_id: String::new(),
            updated_at: Some(now_string()),
        };
        store.save_state(&state)?;
        store.upsert_summary(&TeamSummary {
            team_id,
            name: team.name.clone(),
            topic: team.topic.clone(),
            mode: team.mode,
            status: TeamStatus::Idle,
            member_count: team.members.len(),
            created_at: team.created_at.clone(),
        })?;

        Ok(team)
    }

    /// 清理陈旧运行状态：state 标记 running 但无存活运行时（上次进程中断残留）→ 落盘为 finished。
    ///
    /// 供同步的 list/get 调用；运行时锁争用时跳过清理（不阻塞读路径）。
    fn normalize_stale_state(&self, store: &AgentTeamStore, team_id: &str, state: &mut TeamState) {
        if state.status != TeamStatus::Running {
            return;
        }
        let live = self
            .runtimes
            .try_read()
            .map(|map| map.get(team_id).is_some_and(|rt| rt.is_running()))
            .unwrap_or(false);
        if !live {
            state.status = TeamStatus::Finished;
            let _ = store.save_state(state);
        }
    }

    /// 列出团队摘要（状态合并自 `state.json`，与详情接口保持一致）。
    pub fn list(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
    ) -> Result<Vec<TeamSummary>, String> {
        let store = self.store(partition, active_workspace);
        let mut teams = store.list_teams()?;
        for summary in &mut teams {
            if let Ok(mut state) = store.load_state(&summary.team_id) {
                self.normalize_stale_state(&store, &summary.team_id, &mut state);
                summary.status = state.status;
            }
        }
        Ok(teams)
    }

    /// 列出团队摘要（后端真分页：可选 `search` 按 name/topic 大小写不敏感过滤
    /// （`total` 为过滤后总数），按创建时间降序取窗，返回 `(当页摘要, 总数)`；
    /// 仅对当页合并 `state.json` 运行状态）。
    pub fn list_paged(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        offset: usize,
        limit: Option<usize>,
        search: Option<&str>,
    ) -> Result<(Vec<TeamSummary>, usize), String> {
        let store = self.store(partition, active_workspace);
        let (mut teams, total) = store.list_teams_paged(offset, limit, search)?;
        for summary in &mut teams {
            if let Ok(mut state) = store.load_state(&summary.team_id) {
                self.normalize_stale_state(&store, &summary.team_id, &mut state);
                summary.status = state.status;
            }
        }
        Ok((teams, total))
    }

    /// 团队详情（定义 + 状态）。
    pub fn get(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<(TeamDef, TeamState), String> {
        let store = self.store(partition, active_workspace);
        let def = store.load_team(team_id)?;
        let mut state = store.load_state(team_id).unwrap_or_else(|_| TeamState {
            team_id: team_id.to_string(),
            status: TeamStatus::Idle,
            turn: 0,
            active_member: None,
            session_id: String::new(),
            updated_at: None,
        });
        self.normalize_stale_state(&store, team_id, &mut state);
        Ok((def, state))
    }

    /// 团队工作空间绝对路径（按 `workdir_mode` 分流），供前端 Canvas 打开团队产物。
    /// 归属工作区取自团队记录，旧数据回退当前激活工作区。
    pub fn workspace_path(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> PathBuf {
        let store = self.store(partition, active_workspace);
        match store.load_team(team_id) {
            Ok(team) => store.team_workspace_dir_for(
                Self::workspace_of(active_workspace, &team),
                team_id,
                team.workdir_mode,
            ),
            Err(_) => store.team_workspace_dir(team_id),
        }
    }

    /// 判断给定路径是否为某团队的工作空间（团队根或其子目录），供文件 API 白名单校验。
    ///
    /// `workspace_root` 模式下团队空间即整个工作区，白名单随之放宽为「整个工作区」
    /// （ADR-007 已显式接受该安全面，并以启动互斥收敛运行实例）。
    pub fn is_team_workspace(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        path: &Path,
    ) -> bool {
        let store = self.store(partition, active_workspace);
        let Ok(teams) = store.list_teams() else {
            return false;
        };
        teams.iter().any(|t| {
            let dir = match store.load_team(&t.team_id) {
                Ok(team) => store.team_workspace_dir_for(
                    Self::workspace_of(active_workspace, &team),
                    &t.team_id,
                    team.workdir_mode,
                ),
                Err(_) => store.team_workspace_dir(&t.team_id),
            };
            path.starts_with(dir)
        })
    }

    /// 团队任务看板（`tasks.json`）。文件不存在时返回空看板（新团队）。
    pub fn tasks(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<TeamTasks, String> {
        let store = self.store(partition, active_workspace);
        if !store.tasks_path(team_id).exists() {
            return Ok(TeamTasks::empty(team_id));
        }
        store.load_tasks(team_id)
    }

    /// 团队共识（`consensus.json`）。文件不存在时返回空共识（无草案）。
    pub fn consensus(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<TeamConsensus, String> {
        let store = self.store(partition, active_workspace);
        if !store.consensus_path(team_id).exists() {
            return Ok(TeamConsensus::empty(team_id));
        }
        store.load_consensus(team_id)
    }

    /// 团队消息流（单一事实源投影：成员 transcript + 协调日志 → 主会话消息 DTO）。
    pub fn messages(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<Vec<MessageDto>, String> {
        let store = self.store(partition, active_workspace);
        let team = store.load_team(team_id)?;
        let coordinator = store.team_session(team_id)?;
        Ok(super::projection::project_team_messages(
            &team,
            &store.members_dir(team_id),
            &coordinator,
            &store.project_dir(partition),
        ))
    }

    /// 删除团队（先停止运行 → 清理运行时/广播 → 元数据目录 + 索引项）。
    ///
    /// 必须先 stop：运行中的 drive 任务会持续写 `state.json` / 成员 transcript，
    /// 直接删目录会留下孤儿任务向已删除路径写入。
    pub async fn delete(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<(), String> {
        // 停止并移除运行时（drop 后成员句柄释放，drive 任务因 running=false 退出）。
        if let Some(rt) = self.runtimes.write().await.remove(team_id) {
            rt.stop();
        }
        // 移除启动互斥锁条目（防 map 无界增长；删除后无并发 start 可达）。
        self.start_locks.lock().await.remove(team_id);
        // 移除广播通道（订阅端收到 Closed 后自然结束 WS 循环）。
        self.team_broadcast.write().await.remove(team_id);
        let store = self.store(partition, active_workspace);
        store.remove_team_dir(team_id)?;
        store.remove_summary(team_id)
    }

    /// 校验团队是否可启动（供阶段 C 使用）。
    pub fn ensure_startable(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
    ) -> Result<TeamDef, String> {
        let store = self.store(partition, active_workspace);
        let def = store.load_team(team_id)?;
        if def.members.is_empty() {
            return Err("团队没有成员，无法启动".into());
        }
        self.check_workspace_root_conflict_sync(partition, active_workspace, &def)?;
        Ok(def)
    }

    /// `workspace_root` 模式启动互斥校验（ADR-007 D1）。
    ///
    /// 同一工作空间同一时刻至多一个 running 且 `workdir_mode=workspace_root` 的团队：
    /// 多团队并发写同一项目根会静默互相覆盖。`teams_subdir` 团队各自隔离，不受限。
    /// 存活判定以进程内运行时表为准（`state.json` 残留 running 不拦截，ADR-007 D3）。
    ///
    /// 返回 `Err` 时错误信息可行动（含对方团队名与两条出路）。
    /// 本方法为权威门（`start` 全程持锁快照）；同步预检见
    /// [`Self::check_workspace_root_conflict_sync`]。
    async fn check_workspace_root_conflict(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team: &TeamDef,
    ) -> Result<(), String> {
        if team.workdir_mode != WorkdirMode::WorkspaceRoot {
            return Ok(());
        }
        let store = self.store(partition, active_workspace);
        let runtimes = self.runtimes.read().await;
        let live_ids = live_runtime_ids(&runtimes);
        Self::conflict_with_snapshot(&store, active_workspace, team, &live_ids)
    }

    /// 同步预检版（ADR-007 D4）：与权威门共用同一判定实现；运行表读锁被占用
    /// （已有启动在进行）时跳过预检，由 `start` 兜底。
    fn check_workspace_root_conflict_sync(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team: &TeamDef,
    ) -> Result<(), String> {
        if team.workdir_mode != WorkdirMode::WorkspaceRoot {
            return Ok(());
        }
        let Ok(runtimes) = self.runtimes.try_read() else {
            return Ok(());
        };
        let live_ids = live_runtime_ids(&runtimes);
        let store = self.store(partition, active_workspace);
        Self::conflict_with_snapshot(&store, active_workspace, team, &live_ids)
    }

    /// 按给定存活集合判定冲突（`start` 权威门 / `ensure_startable` / 确认链路
    /// 预检的唯一实现）；`live_ids` 为其中**存活运行中**的 team_id，由调用方从
    /// 运行时表组装（见 [`live_runtime_ids`]）。
    fn conflict_with_snapshot(
        store: &AgentTeamStore,
        active_workspace: &Path,
        team: &TeamDef,
        live_ids: &[String],
    ) -> Result<(), String> {
        let Ok(teams) = store.list_teams() else {
            return Ok(());
        };
        // 收集候选（同分区其它团队）。
        let candidates: Vec<TeamDef> = teams
            .iter()
            .filter(|s| s.team_id != team.team_id)
            .filter_map(|s| store.load_team(&s.team_id).ok())
            .collect();
        let live_refs: Vec<&str> = live_ids.iter().map(String::as_str).collect();
        Self::workspace_root_conflict(active_workspace, team, &candidates, &live_refs)
    }

    /// `workspace_root` 互斥预检（确认建团链路，ADR-017 D1）：以拟建团队的工作
    /// 区与工作目录模式判定同工作空间是否已有存活的「工作空间根」团队。
    ///
    /// 管家确认建团前调用可提前拒绝（错误上浮、团队卡保持 pending 可调整后重试）；
    /// 权威门仍在 `start`（拿锁快照）兜底并发窗口。运行表读锁被占用时跳过预检
    /// （同 [`Self::check_workspace_root_conflict_sync`] 策略）。`teams_subdir`
    /// 不受限。
    pub fn ensure_workspace_root_available(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        workspace: &Path,
        workdir_mode: WorkdirMode,
    ) -> Result<(), String> {
        if workdir_mode != WorkdirMode::WorkspaceRoot {
            return Ok(());
        }
        // 拟建团队以空 `team_id` 构造（尚无真实 id）：候选过滤 `team_id != ""`
        // 不排除任何既有团队；`workspace_of` 取传入 workspace。
        let pending = TeamDef {
            team_id: String::new(),
            name: String::new(),
            topic: String::new(),
            mode: TeamMode::Collaboration,
            coord_mode: CoordMode::Flat,
            members: Vec::new(),
            max_turns: 1,
            created_at: String::new(),
            workspace_path: Some(ava_harness::transcript::strip_verbatim_prefix(
                &workspace.to_string_lossy(),
            )),
            owner_uid: partition.uid().map(str::to_string),
            workdir_mode,
        };
        self.check_workspace_root_conflict_sync(partition, active_workspace, &pending)
    }

    /// 互斥判定纯函数（供 `check_workspace_root_conflict` 与单测共用）。
    ///
    /// `candidates` 为同分区其它团队定义，`live_ids` 为其中**存活运行中**的 team_id。
    /// 仅当本团队为 `workspace_root`、且存在同工作空间、同为 `workspace_root`、
    /// 且存活运行的其它团队时返回可行动错误。
    fn workspace_root_conflict(
        active_workspace: &Path,
        team: &TeamDef,
        candidates: &[TeamDef],
        live_ids: &[&str],
    ) -> Result<(), String> {
        if team.workdir_mode != WorkdirMode::WorkspaceRoot {
            return Ok(());
        }
        let target_ws = Self::workspace_of(active_workspace, team);
        for other in candidates {
            if other.team_id == team.team_id {
                continue;
            }
            if other.workdir_mode != WorkdirMode::WorkspaceRoot {
                continue;
            }
            if Self::workspace_of(active_workspace, other) != target_ws {
                continue;
            }
            if !live_ids.contains(&other.team_id.as_str()) {
                continue;
            }
            return Err(format!(
                "工作空间 {} 已有运行中的「工作空间根」团队《{}》。\
                 同一工作空间同时只允许一个直连项目根的团队运行——\
                 请先停止该团队，或把本团队改为「团队子目录」模式。",
                target_ws.display(),
                other.name
            ));
        }
        Ok(())
    }

    /// 智能体广场列表（供前端选择已有智能体作为成员）。
    pub fn available_agents(&self) -> Vec<crate::agents::AgentDef> {
        self.agents.list(None)
    }

    /// 组队生成：根据主题与团队形态经 LLM 生成成员角色配置，并落盘到智能体广场。
    ///
    /// provider 跟随会话服务默认模型；未配置模型或无路由时以中文错误透出。
    /// 生成结果以 `source=user` 写入广场（与用户手动创建等价，可编辑/删除/复用），
    /// 同名时自动追加序号；真实 `agent_type` 回填到返回项。
    pub async fn generate_members(
        &self,
        topic: &str,
        mode: TeamMode,
        count: usize,
    ) -> Result<Vec<formation::GeneratedMember>, String> {
        if topic.trim().is_empty() {
            return Err("团队主题不能为空".into());
        }
        let model = self.sessions.default_model_name();
        if model.is_empty() {
            return Err("未配置默认模型，无法智能生成".into());
        }
        let provider = self
            .sessions
            .resolve_provider(None)
            .ok_or_else(|| "未找到默认模型的路由，无法智能生成".to_string())?;
        let mut members = formation::generate_members(provider, model, topic, mode, count).await?;

        // 落盘：LLM 成功后才写广场，避免半成品；单个失败即整体失败（已落盘的保留，
        // 用户可在广场手动删除）。
        for member in &mut members {
            let def = self
                .agents
                .create_with_unique_name(crate::agents::AgentInput {
                    agent_name: member.name.clone(),
                    agent_role: member.role.label().to_string(),
                    agent_background: member.background.clone(),
                    traits: Vec::new(),
                    domain: None,
                    avatar: None,
                    skills: Vec::new(),
                    tools: Vec::new(),
                    when_to_use: None,
                })
                .map_err(|e| format!("生成智能体落盘失败（{}）: {e}", member.name))?;
            member.name = def.agent_name;
            member.agent_type = Some(def.agent_type);
        }
        Ok(members)
    }

    /// 订阅团队事件流（前端 WS 按 team_id 订阅）。
    pub async fn subscribe_team_events(
        &self,
        team_id: &str,
    ) -> tokio::sync::broadcast::Receiver<crate::session_run::SessionEvent> {
        let mut map = self.team_broadcast.write().await;
        if let Some(tx) = map.get(team_id) {
            return tx.subscribe();
        }
        // 缓冲 4096：并行模式下多成员 delta 叠加速率可达每秒数百条，256 仅约
        // 1.7s 余量，WS 转发一旦背压即 Lagged 丢帧（前端内容跳段）。
        let (tx, rx) = tokio::sync::broadcast::channel(4096);
        map.insert(team_id.to_string(), tx);
        rx
    }

    /// 启动团队运行（幂等：已运行则忽略）。
    ///
    /// `only` 为 mention 定向启动的成员子集（member_id 列表）：手动启动传 `None`
    /// （全员）；停止态任务消息按 mention 定向时传被提及成员列表。
    pub async fn start(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
        only: Option<&[String]>,
    ) -> Result<(), String> {
        // 每团队启动互斥：并发 start 在此串行化（幂等检查与 runtime 插入之间隔着
        // TeamRuntime::start 的整个异步装配，无锁时双方都能通过检查 → 双 drive）。
        // 用 lock_owned 的 OwnedMutexGuard：专为跨 await 持有设计（tokio MutexGuard
        // 被 clippy await-holding-invalid-types 禁止跨 await）。
        let lock = Arc::clone(
            self.start_locks
                .lock()
                .await
                .entry(team_id.to_string())
                .or_default(),
        );
        let _guard = lock.lock_owned().await;
        // 已运行则忽略（拿锁后再查，覆盖首个 start 装配期间到达的并发调用）。
        if let Some(rt) = self.runtimes.read().await.get(team_id) {
            if rt.is_running() {
                return Ok(());
            }
        }
        // 团队归属工作区随团队记录解析（旧数据回退当前激活工作区）：运行时据此
        // 落盘公共工作空间与成员会话，避免切换激活工作区后产物写到别处。
        let team = self.store(partition, active_workspace).load_team(team_id)?;
        if team.members.is_empty() {
            return Err("团队没有成员，无法启动".into());
        }
        // ADR-007 D1：workspace_root 团队同工作空间互斥（权威门，拿锁后判定）。
        self.check_workspace_root_conflict(partition, active_workspace, &team)
            .await?;
        let store = self.store(partition, Self::workspace_of(active_workspace, &team));
        // 团队事件通道。
        let tx = {
            let mut map = self.team_broadcast.write().await;
            if let Some(tx) = map.get(team_id) {
                tx.clone()
            } else {
                // 与 subscribe_team_events 保持同容量（见其注释）。
                let (tx, _) = tokio::sync::broadcast::channel(4096);
                map.insert(team_id.to_string(), tx.clone());
                tx
            }
        };
        let running = Arc::new(AtomicBool::new(false));
        let runtime = TeamRuntime::start(
            &team,
            store,
            Arc::clone(&self.sessions),
            Arc::clone(&self.feed),
            partition.clone(),
            tx,
            running,
            only,
        )
        .await?;
        // 运行结束清理：drive 收尾 notify 后从 runtimes 表移除自身（幂等：仅当
        // 表中仍是本次 runtime 时移除，避免误删重启后的新 runtime）；收尾时
        // 同步发「运行结束」摘要信件（ADR-010 D1）。
        let runtimes = Arc::clone(&self.runtimes);
        let finished = runtime.finished_signal();
        let cleanup_team_id = team_id.to_string();
        let cleanup_runtime = Arc::clone(&runtime);
        let cleanup_feed = Arc::clone(&self.feed);
        let cleanup_name = team.name.clone();
        tokio::spawn(async move {
            finished.notified().await;
            cleanup_feed.emit(super::feed::team_finished_line(&cleanup_name, &cleanup_team_id));
            let mut map = runtimes.write().await;
            if map
                .get(&cleanup_team_id)
                .is_some_and(|rt| Arc::ptr_eq(rt, &cleanup_runtime))
            {
                map.remove(&cleanup_team_id);
            }
        });
        self.runtimes
            .write()
            .await
            .insert(team_id.to_string(), Arc::clone(&runtime));
        // butler 回流：团队启动摘要（ADR-010 D1）。
        self.feed.emit(super::feed::team_started_line(
            &team.name,
            team_id,
            team.members.len(),
        ));
        Ok(())
    }

    /// 停止团队运行。
    pub async fn stop(&self, team_id: &str) -> Result<(), String> {
        if let Some(rt) = self.runtimes.read().await.get(team_id) {
            rt.stop();
        }
        Ok(())
    }

    /// 用户消息（成员化：人类用户与智能体成员同构）。
    ///
    /// - 运行中：经 mpsc 通道投递——消息以用户成员身份落团队消息流，并向运行中
    ///   成员插话（mention 命中时仅投递给被提及成员）。
    /// - 停止态：以用户成员身份落团队消息流（先于启动，保证首轮黑板包含本消息）
    ///   → WS 广播 `team_user_message`（`offline` 标记供前端即时回显）→ 按 mention
    ///   定向自动启动（有效提及仅启动被提及成员；无有效提及全员）。启动失败不回滚
    ///   落盘（消息留待下次手动启动进黑板），仅记告警。
    pub async fn send_intervention(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
        text: &str,
    ) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("消息不能为空".into());
        }
        // 运行中：通道投递（落流 + 插话）。
        if let Some(rt) = self.runtimes.read().await.get(team_id) {
            if rt.is_running() {
                return rt.send_intervention(text);
            }
        }
        // 停止态：落流 → WS 广播 → 按 mention 定向自动启动。
        let store = self.store(partition, active_workspace);
        let team = store.load_team(team_id)?;
        let mentions = parse_mentions(text, &team.members);
        // 停止态消息发生在下次运行首轮之前，故轮次为 None。
        store
            .team_session(team_id)?
            .append_user_message(text, None)?;
        // 广播挂 service 层 team_broadcast（与 runtime 生命周期无关）。
        if let Some(tx) = self.team_broadcast.read().await.get(team_id) {
            let _ = tx.send(crate::session_run::SessionEvent::Notice {
                uuid: ava_harness::transcript::next_uuid(),
                kind: "team_user_message".into(),
                text: serde_json::json!({
                    "team_id": team_id,
                    "text": text,
                    "sender_id": crate::agent_team::team_session::USER_MEMBER_ID,
                    "sender_name": crate::agent_team::team_session::USER_MEMBER_NAME,
                    "offline": true,
                })
                .to_string(),
                usage: None,
            });
        }
        let only: Option<Vec<String>> =
            (!mentions.is_empty()).then(|| mentions.into_iter().map(|(id, _)| id).collect());
        if let Err(e) = self
            .start(partition, active_workspace, team_id, only.as_deref())
            .await
        {
            tracing::warn!(team = %team_id, error = %e, "团队停止态用户消息自动启动失败");
        }
        Ok(())
    }

    /// 团队运行状态。
    pub async fn is_running(&self, team_id: &str) -> bool {
        self.runtimes
            .read()
            .await
            .get(team_id)
            .map(|rt| rt.is_running())
            .unwrap_or(false)
    }

    /// 关联用户任务：把团队任务 `linked_todo` 指向某用户任务 id（不复制内容）。
    ///
    /// 阶段 E：团队任务与用户任务表（`user.db.tasks`）以引用方式关联，便于用户在
    /// 任务中心回溯团队产出。`todo_id` 为 `user.db.tasks` 中已有任务的 id；若团队任务
    /// 已导出（`exported_task_id`），则自动回填 `linked_todo`。
    pub fn link_task_to_todo(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
        task_id: &str,
        todo_id: &str,
    ) -> Result<(), String> {
        let store = self.store(partition, active_workspace);
        // 读改写事务化：与成员工具的并发变更互不覆盖。
        store.mutate_tasks(team_id, |tasks| {
            let task = tasks
                .tasks
                .iter_mut()
                .find(|t| t.task_id == task_id)
                .ok_or_else(|| format!("团队任务 {task_id} 不存在"))?;
            task.linked_todo = Some(todo_id.to_string());
            tasks.updated_at = now_string();
            Ok(())
        })
    }

    /// 导出团队任务为自动化任务（写入 `user.db.tasks`，记录 `exported_task_id`）。
    ///
    /// 阶段 E：团队完成后可将任务导出为可定时复跑的自动化任务。导出内容以团队任务
    /// 标题 + 交付物为提示词，采用单次调度（`at:`）方式；`exported_task_id` 记录
    /// `user.db.tasks` 中的新任务 id。若已导出则返回既有 id（幂等）。
    pub async fn export_task(
        &self,
        partition: &UserPartition,
        active_workspace: &Path,
        team_id: &str,
        task_id: &str,
    ) -> Result<String, String> {
        let store = self.store(partition, active_workspace);
        let tasks = store.load_tasks(team_id)?;
        let task = tasks
            .tasks
            .iter()
            .find(|t| t.task_id == task_id)
            .ok_or_else(|| format!("团队任务 {task_id} 不存在"))?;
        // 幂等：已导出直接返回。
        if let Some(existing) = &task.exported_task_id {
            return Ok(existing.clone());
        }

        // 构造自动化任务：标题 + 交付物作为提示词，单次调度（立即执行）。
        let deliverable = task.deliverable.clone().unwrap_or_default();
        let prompt = format!(
            "【团队任务导出】{}\n\n{}",
            task.title,
            if deliverable.is_empty() {
                "按团队共识结论执行并产出成果。".to_string()
            } else {
                format!("交付物要求：{deliverable}")
            }
        );
        let input = TaskInput {
            description: format!("[团队] {}", task.title),
            cron: format!("at:{}", Utc::now().to_rfc3339()),
            prompt,
            workspace_path: Some(self.workspace_root.to_string_lossy().to_string()),
            // 团队导出任务保持既有语义：单次执行，独立会话。
            session_mode: SessionMode::Independent,
            source: TaskSource::Owner,
        };
        let new_id = self.tasks.add_task(input).await?;

        // 回填 exported_task_id（读改写事务化：并发下以既有导出为准，不覆盖）。
        store.mutate_tasks(team_id, |tasks| {
            if let Some(t) = tasks.tasks.iter_mut().find(|t| t.task_id == task_id) {
                if t.exported_task_id.is_none() {
                    t.exported_task_id = Some(new_id.clone());
                    t.linked_todo = t.linked_todo.clone().or(Some(new_id.clone()));
                }
            }
            tasks.updated_at = now_string();
            Ok(())
        })?;
        Ok(new_id)
    }
}

/// 生成团队 id（`team-<hex>`）。
fn generate_team_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("team-{nanos:016x}")
}

/// 当前时间字符串（`YYYY-MM-DD HH:MM:SS`）。
fn now_string() -> String {
    // 简单实现：毫秒时间戳（避免引入 chrono 依赖）。
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
