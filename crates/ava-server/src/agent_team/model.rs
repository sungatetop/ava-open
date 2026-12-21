//! 智能体团队数据模型。
//!
//! 团队模块是面向用户的「多智能体仿真」舞台：用户自由组建团队（选择/生成成员、
//! 配置协作模式），由团队调度器驱动多个**对等的主智能体**围绕主题协作，最终产出
//! 共识结论。与主会话的 swarm 工具（主智能体委派子智能体）是互不隶属的两个概念。
//!
//! 数据归属：
//! - 团队元数据（`TeamDef` / `TeamState` / `TeamTask` / `TeamConsensus` / `TeamMember`）
//!   以 JSON 落盘到数据目录 `projects/<project-dir>/teams/`。
//! - 团队/成员消息流以 JSONL 落盘（复用 `ava_harness::transcript::Session`）。
//! - 团队**公共工作空间**（文件产物）落在当前激活工作区 `.teams/<teamId>/`，
//!   全体成员共享（对齐 Qbot）。

use serde::{Deserialize, Serialize};

/// 团队运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamStatus {
    /// 已创建，未运行。
    Idle,
    /// 运行中。
    Running,
    /// 已暂停。
    Paused,
    /// 已结束（达成共识或用户停止）。
    Finished,
}

/// 团队协作形态（决定角色组合约束与共识协议）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamMode {
    /// 头脑风暴：多参与者自由发散，产出候选清单。
    Brainstorm,
    /// 辩论：正反方对抗，主持者仲裁，产出结论。
    Debate,
    /// 苏格拉底：导师引导，参与者逐步深挖，产出洞察。
    Socratic,
    /// 会议：参与者在主持者主持下讨论，产出纪要。
    Meeting,
    /// 协作：分工执行，产出可交付成果。
    Collaboration,
}

impl TeamMode {
    /// 该形态对团队角色的强制要求（用于创建时的角色组合校验）。
    ///
    /// 返回 `(planner, moderator, participants)` 的最小数量要求：
    /// - `planner`：是否需要规划者。
    /// - `moderator`：是否需要主持者。
    /// - `participants`：最少参与者数量。
    pub fn role_requirements(&self) -> (bool, bool, usize) {
        match self {
            TeamMode::Brainstorm => (false, false, 2),
            TeamMode::Debate => (false, true, 2),
            TeamMode::Socratic => (false, true, 1),
            TeamMode::Meeting => (true, true, 1),
            TeamMode::Collaboration => (true, false, 1),
        }
    }

    /// 中文展示名（校验错误提示用，与前端角色术语保持一致）。
    pub fn label(&self) -> &'static str {
        match self {
            TeamMode::Brainstorm => "头脑风暴",
            TeamMode::Debate => "结构化辩论",
            TeamMode::Socratic => "苏格拉底教学",
            TeamMode::Meeting => "模拟会议",
            TeamMode::Collaboration => "多智能体协作",
        }
    }
}

/// 协调模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordMode {
    /// 扁平：成员经消息总线自由协作，无负责人。
    #[default]
    Flat,
    /// 负责人调度：负责人规划/分派/审核，其余成员执行。
    LeaderDriven,
}

/// 团队成员角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    Planner,
    Worker,
    Moderator,
    Participant,
    Observer,
}

impl MemberRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemberRole::Planner => "planner",
            MemberRole::Worker => "worker",
            MemberRole::Moderator => "moderator",
            MemberRole::Participant => "participant",
            MemberRole::Observer => "observer",
        }
    }

    /// 中文展示名（落盘到智能体广场的 `agent_role` 用）。
    pub fn label(&self) -> &'static str {
        match self {
            MemberRole::Planner => "规划者",
            MemberRole::Worker => "工作者",
            MemberRole::Moderator => "主持者",
            MemberRole::Participant => "参与者",
            MemberRole::Observer => "观察者",
        }
    }
}

/// 成员生命周期阶段（运行中动态扩员）：`active` = 已装配 run 句柄、参与当前
/// 运行轮转；`inactive` = 花名册在册但未参与当前运行（定向启动未入选，待运行
/// 中被 @ 扩员）。旧 team.json 缺省 active（对齐定向启动前「全员参与」语义）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberPhase {
    #[default]
    Active,
    Inactive,
}

impl MemberPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemberPhase::Active => "active",
            MemberPhase::Inactive => "inactive",
        }
    }
}

/// 团队成员定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamMember {
    /// 成员 id（`member-<n>` 或 `agent-<agentId>`）。
    pub member_id: String,
    /// 成员显示名。
    pub name: String,
    /// 团队内角色。
    pub role: MemberRole,
    /// 成员背景/系统提示词补充。
    pub background: String,
    /// 关联的智能体定义 id（来自 AgentRegistry，可选）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 成员级模型覆盖（ADR-013 D2 / ADR-014；形如 `provider:model` 或裸模型名，
    /// `None` 时沿用会话默认模型解析链。旧 team.json 缺省 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 是否团队负责人（仅 `LeaderDriven` 下有意义）。
    #[serde(default)]
    pub is_leader: bool,
    /// 成员会话 id（持久身份：成员 transcript 跨团队运行连续，是回放与黑板重建的
    /// 事实源；旧 team.json 缺省为 None，首次启动时新建并回写）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 生命周期阶段（定向启动未入选成员为 inactive，运行中扩员后转 active；
    /// 手动全员启动重置为 active。旧 team.json 缺省 active）。
    #[serde(default)]
    pub phase: MemberPhase,
}

/// 团队工作目录模式（ADR-013 D3）：决定团队公共工作空间落在哪里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkdirMode {
    /// 团队子目录（缺省）：产物落 `<workspace>/.teams/<teamId>/`，与项目文件隔离。
    #[default]
    TeamsSubdir,
    /// 工作空间根：不建子目录，团队直接读写项目工作空间根。
    ///
    /// 并发约束见 ADR-007：同一工作空间同一时刻至多一个 running 的
    /// `workspace_root` 团队。
    WorkspaceRoot,
}

impl WorkdirMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorkdirMode::TeamsSubdir => "teams_subdir",
            WorkdirMode::WorkspaceRoot => "workspace_root",
        }
    }

    /// 中文展示名（错误提示与前端文案对齐）。
    pub fn label(&self) -> &'static str {
        match self {
            WorkdirMode::TeamsSubdir => "团队子目录",
            WorkdirMode::WorkspaceRoot => "工作空间根",
        }
    }
}

/// 团队定义（`team.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamDef {
    pub team_id: String,
    pub name: String,
    /// 团队协作主题/任务。
    pub topic: String,
    pub mode: TeamMode,
    pub coord_mode: CoordMode,
    pub members: Vec<TeamMember>,
    /// 最大轮数上限（终止条件之一）。
    pub max_turns: usize,
    pub created_at: String,
    /// 团队公共工作空间（`<workspace>/.teams/<teamId>/`）所属工作区路径。
    ///
    /// 创建时确定（缺省 = 当前激活工作区，用户可指定其他工作区）；团队元数据
    /// 存于用户分区，故必须随团队记录归属，避免切换激活工作区后产物失联。
    /// 旧数据缺省 `None`（运行时回退当前激活工作区）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    /// 工作目录模式（ADR-013 D3）。旧数据缺省 `teams_subdir`（既有行为不变）。
    #[serde(default, skip_serializing_if = "is_default_workdir_mode")]
    pub workdir_mode: WorkdirMode,
    /// 团队归属用户 uid（ADR-008）。
    ///
    /// 归属事实记录，不参与路径派生（路径已由用户分区表达）；用于存量迁移判定
    /// 与审计。旧数据缺省 `None`，由迁移回填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_uid: Option<String>,
}

/// `workdir_mode` 为缺省值时省略字段（旧 `team.json` 不因新字段产生 diff）。
///
/// 签名须为 `&WorkdirMode`：serde 的 `skip_serializing_if` 以引用调用。
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_workdir_mode(mode: &WorkdirMode) -> bool {
    *mode == WorkdirMode::TeamsSubdir
}

/// 团队运行状态（`state.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamState {
    pub team_id: String,
    pub status: TeamStatus,
    /// 当前已执行轮数。
    pub turn: usize,
    /// 当前活跃成员 id（用于前端高亮）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_member: Option<String>,
    /// 团队级会话 id（`messages.jsonl` 对应 session id）。
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// 团队任务看板（`tasks.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamTasks {
    pub team_id: String,
    /// 任务计划（`LeaderDriven` 下由 planner 产出）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub tasks: Vec<TeamTask>,
    pub updated_at: String,
    /// 下一个任务序号（任务 id 单调递增 `task-<n>`；旧格式文件缺省 0，
    /// 首次派号时按既有任务推进，见 [`TeamTasks::next_task_id`]）。
    #[serde(default)]
    pub next_task_number: u64,
}

impl TeamTasks {
    /// 空任务看板（文件缺失/新团队的起始态）。
    pub fn empty(team_id: &str) -> Self {
        Self {
            team_id: team_id.to_string(),
            plan: None,
            tasks: Vec::new(),
            updated_at: String::new(),
            next_task_number: 0,
        }
    }

    /// 生成下一个任务 id（单调序号 `task-<n>`）。
    ///
    /// `next_task_number` 为缺省值 0（旧格式文件）时按既有任务推进：取
    /// `task-<数字>` 后缀的最大值，并以任务条数兜底（兼容旧 hex id），
    /// 保证新序号与历史 id 不冲突且严格递增。
    pub fn next_task_id(&mut self) -> String {
        if self.next_task_number == 0 {
            let mut base = self.tasks.len() as u64;
            for task in &self.tasks {
                if let Some(n) = task
                    .task_id
                    .strip_prefix("task-")
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    base = base.max(n);
                }
            }
            self.next_task_number = base;
        }
        self.next_task_number += 1;
        format!("task-{}", self.next_task_number)
    }
}

/// 单个团队任务项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamTask {
    pub task_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 负责人（成员 id）。
    pub assignee: String,
    #[serde(default)]
    pub status: TeamTaskStatus,
    /// 乐观锁版本号：任务每次变更 +1。更新/认领/审核须携带所见 revision
    /// （CAS），不匹配即拒绝并要求重读看板，防止并行成员间静默覆盖他人变更。
    #[serde(default)]
    pub revision: u64,
    /// 交付物摘要。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deliverable: Option<String>,
    /// 审核人（成员 id，`LeaderDriven` 下由负责人审核）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_status: Option<ReviewStatus>,
    /// 关联的用户任务引用（不复制内容）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_todo: Option<String>,
    /// 导出为自动化任务后的 id（`user.db.tasks`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exported_task_id: Option<String>,
}

/// 团队任务状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamTaskStatus {
    /// 待办（默认）。
    #[default]
    Todo,
    InProgress,
    Done,
}

/// 任务审核状态（`LeaderDriven` 下由负责人审核）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
}

/// 团队共识（`consensus.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamConsensus {
    pub team_id: String,
    /// 共识状态机。
    pub state: ConsensusState,
    /// 草案（由某成员提出）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// 草案提出者成员 id。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_author: Option<String>,
    /// 最终共识结论（达成后写入）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    /// 各成员的审核意见（member_id → 意见）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<ConsensusReview>,
    pub updated_at: String,
}

impl TeamConsensus {
    /// 空共识（文件缺失/新团队的起始态）。
    pub fn empty(team_id: &str) -> Self {
        Self {
            team_id: team_id.to_string(),
            state: ConsensusState::NoDraft,
            draft: None,
            draft_author: None,
            conclusion: None,
            reviews: Vec::new(),
            updated_at: String::new(),
        }
    }
}

/// 共识状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsensusState {
    /// 尚无草案。
    NoDraft,
    /// 草案已提交，等待审核。
    AwaitingReview,
    /// 已达成共识（结论写入）。
    Approved,
    /// 已定稿（`conclusion` 为最终结果）。
    Concluded,
    /// 审核未通过（需重工）。
    Failed,
}

/// 单条共识审核意见。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsensusReview {
    /// 审核者成员 id。
    pub reviewer: String,
    /// 是否同意。
    pub approve: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub at: String,
}

/// 团队列表索引项（`teams.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSummary {
    pub team_id: String,
    pub name: String,
    pub topic: String,
    pub mode: TeamMode,
    pub status: TeamStatus,
    pub member_count: usize,
    pub created_at: String,
}

/// 团队列表索引（`teams.json` 顶层结构）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TeamIndex {
    pub teams: Vec<TeamSummary>,
}

/// 清洗成员名称（ADR-017 D2）：保留字母（含 CJK）、数字、`_`、`-`，其余字符
/// 折叠为 `-`，并去除首尾 `-`。
fn sanitize_member_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// 批量生成唯一成员 id（ADR-017 D2）。
///
/// 按输入顺序清洗名称，基础 id 为 `member-<清洗后名称>`；与同队列已有 id 碰撞时
/// 依次追加 `-2`、`-3`… 取首个未占用值（一次性生成，稳定可复现）。任一名称
/// 清洗后为空（空名称/纯符号）即返回错误，不做自动编号。
///
/// 同一规则用于 `create_agent_team`（REST）与 `confirm_team_start`（卡片确认）；
/// 成员名称字段原样保留，不做清洗改写。
pub fn generate_member_ids<'a, I>(names: I) -> Result<Vec<String>, String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut used = std::collections::HashSet::new();
    let mut ids = Vec::new();
    for name in names {
        let clean = sanitize_member_name(name);
        if clean.is_empty() {
            return Err(format!("成员名称不能为空或仅含符号: {name:?}"));
        }
        let base = format!("member-{clean}");
        let mut candidate = base.clone();
        let mut suffix = 1usize;
        while used.contains(&candidate) {
            suffix += 1;
            candidate = format!("{base}-{suffix}");
        }
        used.insert(candidate.clone());
        ids.push(candidate);
    }
    Ok(ids)
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
