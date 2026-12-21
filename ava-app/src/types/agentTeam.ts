// 智能体团队（多智能体仿真）类型定义。
// 镜像后端 ava-server::agent_team 模型与设计文档
// (docs/design/ava-agent-team-user-simulation-design.md)。
// 后端接口暂未落地，本文件类型为前端契约占位。

// 团队形态（协作模式）
export type AgentTeamType =
  | "debate" // 结构化辩论
  | "socratic" // 苏格拉底教学
  | "brainstorm" // 头脑风暴
  | "meeting" // 模拟会议
  | "collaboration"; // 多智能体协作

export type CoordinationMode = "flat" | "leader_driven";

/** 团队运行状态（镜像后端 TeamStatus：idle/running/paused/finished 四态映射）。 */
export type AgentTeamStatus = "pending" | "running" | "stopped" | "completed";

// 成员角色类型
export type AgentType =
  | "planner"
  | "worker"
  | "moderator"
  | "participant"
  | "observer";

export interface AgentTeamAgentConfig {
  agent_id: string; // 确定性身份 agentName@teamName
  agent_name: string;
  agent_type: AgentType;
  background?: string;
  model?: string;
  /** 生命周期阶段（运行中动态扩员）：inactive = 花名册在册未参与当前运行 */
  phase?: "active" | "inactive";
}

/** 团队交付文件坐标（成员 Present 成功后经 team_deliverables 载荷宣告）。 */
export interface TeamDeliverableFile {
  /** 交付文件路径（成员 Present 宣告的原样坐标，通常为绝对路径）。 */
  path: string;
  /** 展示名（缺省时由路径末段兜底）。 */
  display: string;
  description?: string;
}

export interface AgentTeam {
  id: string;
  name: string;
  topic: string;
  team_type: AgentTeamType;
  coordination_mode: CoordinationMode;
  agent_configs: AgentTeamAgentConfig[];
  /** 成员数量（列表摘要接口透出；详情可据 agent_configs 计算） */
  member_count?: number;
  leader_agent_id?: string;
  max_turns: number; // 最大轮数（正整数，无「无限」语义）
  status: AgentTeamStatus;
  /** 当前轮次（运行状态透出，0 表示未开始） */
  turn?: number;
  /** 团队工作空间绝对路径（Canvas 打开团队产物用，详情接口透出） */
  workspace_path?: string;
  created_at?: number;
  updated_at?: number;
}

/**
 * 团队工作目录模式（镜像后端 WorkdirMode，snake_case wire 值）：
 * - teams_subdir（缺省）：产物落 `<workspace>/.teams/<teamId>/`，与项目文件隔离；
 * - workspace_root：不建子目录，团队直接读写工作区根（同一工作区同时仅允许一个运行，ADR-007）。
 */
export type AgentTeamWorkdirMode = "teams_subdir" | "workspace_root";

// 创建团队输入
export interface CreateAgentTeamInput {
  name: string;
  topic: string;
  team_type: AgentTeamType;
  coordination_mode: CoordinationMode;
  agent_configs: AgentTeamAgentConfig[];
  max_turns: number;
  leader_agent_id?: string;
  /** 团队归属工作区路径（缺省 = 当前激活工作区）；决定 `<workspace>/.teams/` 产物位置。 */
  workspace_path?: string;
  /** 工作目录模式（缺省 teams_subdir）；workspace_root 受 ADR-007 运行互斥约束。 */
  workdir_mode?: AgentTeamWorkdirMode;
}

// 任务板（tasks.json 的 UI 镜像；状态机对齐后端 TeamTaskStatus）
export type TeamTaskStatus = "todo" | "in_progress" | "done";

export interface TeamTaskBoardItem {
  id: string;
  title: string;
  assignee: string;
  status: TeamTaskStatus;
  deliverable?: string;
  reviewer?: string;
  review_status: "none" | "approved" | "rejected";
}

// 共识状态（consensus.json 的 UI 镜像）
export type ConsensusDraftStatus =
  | "no_draft"
  | "awaiting_review"
  | "approved"
  | "concluded"
  | "failed";

export interface ConsensusState {
  draft_status: ConsensusDraftStatus;
  conclusion_status: "pending" | "reached" | "failed";
  author_id?: string;
  reviews: {
    reviewer_id: string;
    verdict: string;
    comment?: string;
    at: number;
  }[];
}

