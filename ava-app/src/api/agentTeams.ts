// 智能体团队 API —— 对接后端 /v1/agent-teams 端点。
// 后端模型（ava-server::agent_team）字段与前端契约不同，本模块负责 DTO 映射：
//   TeamDef.mode/coord_mode/members/team_id  ⇄  AgentTeam.team_type/coordination_mode/.../id
// 仅允许经 client.ts 的 api 对象发请求（项目规范 6.3）。

import { api } from "./client";
import type { MessageDto } from "./sessions";
import type {
  AgentTeam,
  AgentTeamAgentConfig,
  AgentTeamStatus,
  AgentTeamType,
  ConsensusState,
  CoordinationMode,
  CreateAgentTeamInput,
  TeamTaskBoardItem,
} from "../types/agentTeam";

// ===== 后端 DTO（镜像 ava-server::agent_team::model） =====

type TeamModeDto = "brainstorm" | "debate" | "socratic" | "meeting" | "collaboration";
type CoordModeDto = "flat" | "leader_driven";
type MemberRoleDto = "planner" | "worker" | "moderator" | "participant" | "observer";
type TeamStatusDto = "idle" | "running" | "paused" | "finished";
type TeamTaskStatusDto = "todo" | "in_progress" | "done";
type ReviewStatusDto = "pending" | "approved" | "rejected";
type ConsensusStateDto =
  | "no_draft"
  | "awaiting_review"
  | "approved"
  | "concluded"
  | "failed";

interface TeamMemberDto {
  member_id: string;
  name: string;
  role: MemberRoleDto;
  background?: string;
  agent_id?: string;
  /** 成员级模型覆盖（ADR-013 D2；`provider:model` 或裸模型名，缺省沿用默认模型）。 */
  model?: string;
  is_leader?: boolean;
  phase?: "active" | "inactive";
}

interface TeamDefDto {
  team_id: string;
  name: string;
  topic: string;
  mode: TeamModeDto;
  coord_mode: CoordModeDto;
  members: TeamMemberDto[];
  max_turns: number;
  created_at: string;
}

interface TeamStateDto {
  team_id: string;
  status: TeamStatusDto;
  turn: number;
  active_member?: string;
  session_id: string;
  updated_at?: string;
}

interface TeamSummaryDto {
  team_id: string;
  name: string;
  topic: string;
  mode: TeamModeDto;
  status: TeamStatusDto;
  member_count: number;
  created_at: string;
}

interface TeamTaskDto {
  task_id: string;
  title: string;
  description?: string;
  assignee: string;
  status: TeamTaskStatusDto;
  deliverable?: string;
  reviewer?: string;
  review_status?: ReviewStatusDto;
  linked_todo?: string;
  exported_task_id?: string;
}

interface TeamTasksDto {
  team_id: string;
  plan?: string;
  tasks: TeamTaskDto[];
  updated_at: string;
}

interface ConsensusReviewDto {
  reviewer: string;
  approve: boolean;
  comment?: string;
  at: string;
}

interface TeamConsensusDto {
  team_id: string;
  state: ConsensusStateDto;
  draft?: string;
  draft_author?: string;
  conclusion?: string;
  reviews: ConsensusReviewDto[];
  updated_at: string;
}

// ===== 字段映射工具 =====

const STATUS_MAP: Record<TeamStatusDto, AgentTeamStatus> = {
  idle: "pending",
  running: "running",
  paused: "stopped",
  finished: "completed",
};

/** 后端状态值 → 前端状态值（WS TeamStatus 等实时事件复用）。 */
export const BACKEND_STATUS_MAP: Record<string, AgentTeamStatus> = STATUS_MAP;

const CONSENSUS_MAP: Record<ConsensusStateDto, ConsensusState["draft_status"]> = {
  no_draft: "no_draft",
  awaiting_review: "awaiting_review",
  approved: "approved",
  concluded: "concluded",
  failed: "failed",
};

/** 后端时间戳字符串 → 毫秒数值（后端统一为毫秒时间戳字符串；非法回退 undefined）。 */
function toMillis(raw: string | undefined): number | undefined {
  if (!raw) return undefined;
  const n = Number(raw);
  return Number.isFinite(n) && n > 0 ? n : undefined;
}

/** 后端 TeamDef → 前端 AgentTeam。 */
function toAgentTeam(def: TeamDefDto, state?: TeamStateDto, workspacePath?: string): AgentTeam {
  const leader = def.members.find((m) => m.is_leader);
  return {
    id: def.team_id,
    name: def.name,
    topic: def.topic,
    team_type: def.mode as AgentTeamType,
    coordination_mode: def.coord_mode as CoordinationMode,
    agent_configs: def.members.map((m) => ({
      agent_id: m.member_id,
      agent_name: m.name,
      agent_type: m.role,
      background: m.background,
      model: m.model,
      phase: m.phase,
    })),
    member_count: def.members.length,
    leader_agent_id: leader?.member_id,
    max_turns: def.max_turns,
    status: state ? STATUS_MAP[state.status] : "pending",
    turn: state?.turn,
    workspace_path: workspacePath,
    created_at: toMillis(def.created_at),
  };
}

/** 后端 TeamSummary → 前端 AgentTeam（列表项，无成员明细）。 */
function toAgentTeamSummary(s: TeamSummaryDto): AgentTeam {
  return {
    id: s.team_id,
    name: s.name,
    topic: s.topic,
    team_type: s.mode as AgentTeamType,
    coordination_mode: "flat",
    agent_configs: [],
    member_count: s.member_count,
    max_turns: 0,
    status: STATUS_MAP[s.status],
    // 后端 created_at 为毫秒时间戳字符串，直接转数值（经 Date 解析会得到 Invalid Date）。
    created_at: toMillis(s.created_at),
  };
}

/** 前端创建输入 → 后端 CreateTeamBody。 */
function toCreateBody(input: CreateAgentTeamInput) {
  return {
    name: input.name,
    topic: input.topic,
    mode: input.team_type as TeamModeDto,
    coord_mode: input.coordination_mode as CoordModeDto,
    // 归属工作区：缺省（undefined）由后端取当前激活工作区。
    workspace_path: input.workspace_path || undefined,
    // 工作目录模式：缺省（undefined）由后端 serde default 取 teams_subdir（ADR-018 D2）。
    workdir_mode: input.workdir_mode,
    members: input.agent_configs.map((c) => ({
      name: c.agent_name,
      role: c.agent_type as MemberRoleDto,
      background: c.background ?? "",
      // 空串按未指定处理（后端同规则过滤）。
      model: c.model?.trim() || undefined,
      agent_id:
        c.agent_id &&
        !c.agent_id.startsWith("member-") &&
        !c.agent_id.startsWith("gen-")
          ? c.agent_id
          : null,
      is_leader: input.leader_agent_id === c.agent_id,
    })),
    max_turns: input.max_turns,
  };
}

/** 后端 TeamTask → 前端 TeamTaskBoardItem（状态直传，对齐 tasks.json）。 */
function toTaskItem(t: TeamTaskDto): TeamTaskBoardItem {
  const reviewStatus: TeamTaskBoardItem["review_status"] =
    t.review_status === "approved"
      ? "approved"
      : t.review_status === "rejected"
        ? "rejected"
        : "none";
  return {
    id: t.task_id,
    title: t.title,
    assignee: t.assignee,
    status: t.status,
    deliverable: t.deliverable,
    reviewer: t.reviewer,
    review_status: reviewStatus,
  };
}

/** 后端 TeamConsensus → 前端 ConsensusState。 */
function toConsensus(c: TeamConsensusDto): ConsensusState {
  return {
    draft_status: CONSENSUS_MAP[c.state],
    conclusion_status:
      c.state === "concluded" ? "reached" : c.state === "failed" ? "failed" : "pending",
    author_id: c.draft_author,
    reviews: (c.reviews ?? []).map((r) => ({
      reviewer_id: r.reviewer,
      verdict: r.approve ? "approved" : "rejected",
      comment: r.comment,
      at: toMillis(r.at) ?? 0,
    })),
  };
}

export const agentTeamsApi = {
  /** 团队列表（摘要，后端真分页：按创建时间降序；limit 缺省返回全部，search 按 name/topic 服务端过滤） */
  list: async (
    offset = 0,
    limit?: number,
    search?: string,
  ): Promise<{ teams: AgentTeam[]; total: number }> => {
    const params = new URLSearchParams({ offset: String(offset) });
    if (limit !== undefined) params.set("limit", String(limit));
    const query = search?.trim();
    if (query) params.set("search", query);
    const data = await api.get<{ teams: TeamSummaryDto[]; total: number }>(
      `/v1/agent-teams?${params.toString()}`,
    );
    return {
      teams: (data.teams ?? []).map(toAgentTeamSummary),
      total: data.total ?? 0,
    };
  },

  /** 团队详情（定义 + 状态 + 工作空间路径） */
  get: async (id: string): Promise<AgentTeam> => {
    const data = await api.get<{
      team: TeamDefDto;
      state?: TeamStateDto;
      workspace_path?: string;
    }>(`/v1/agent-teams/${id}`);
    return toAgentTeam(data.team, data.state, data.workspace_path);
  },

  /** 团队消息流（单一事实源投影：成员 transcript + 协调日志，MessageDto →
   *  Message 的映射由视图层 toMessages 完成，与主会话共用同一投影）。 */
  getMessages: async (id: string): Promise<MessageDto[]> =>
    api.get<MessageDto[]>(`/v1/agent-teams/${id}/messages`),

  /** 创建团队 */
  create: async (input: CreateAgentTeamInput): Promise<AgentTeam> => {
    const data = await api.post<TeamDefDto>("/v1/agent-teams", toCreateBody(input));
    return toAgentTeam(data);
  },

  /** 删除团队 */
  remove: async (id: string): Promise<void> => {
    await api.delete<void>(`/v1/agent-teams/${id}`);
  },

  /** 智能生成成员角色（后端组队服务：主题 → LLM 生成成员配置，并落盘智能体广场） */
  generateAgents: async (
    topic: string,
    teamType: AgentTeamType,
    count?: number,
  ): Promise<AgentTeamAgentConfig[]> => {
    const data = await api.post<{
      agents: {
        name: string;
        role: MemberRoleFE;
        background: string;
        agent_type?: string;
      }[];
    }>("/v1/agent-teams/generate-agents", {
      topic,
      mode: teamType,
      ...(count ? { count } : {}),
    });
    // 后端已把生成结果落盘到智能体广场，agent_type 为真实广场 id；
    // 缺失时回退临时 id（兼容旧后端），提交时经 toCreateBody 归一为 null。
    const stamp = Date.now();
    return (data.agents ?? []).map((m, i) => ({
      agent_id: m.agent_type ?? `gen-${stamp}-${i}`,
      agent_name: m.name,
      agent_type: m.role,
      background: m.background,
    }));
  },

  /** 启动团队 */
  start: async (id: string): Promise<void> => {
    await api.post<void>(`/v1/agent-teams/${id}/start`);
  },

  /** 停止团队 */
  stop: async (id: string): Promise<void> => {
    await api.post<void>(`/v1/agent-teams/${id}/stop`);
  },

  /** 用户消息（运行中干预 / 停止态任务消息自动启动；mention token 由输入组件嵌入文本，后端解析定向） */
  sendMessage: async (id: string, text: string): Promise<void> => {
    await api.post<void>(`/v1/agent-teams/${id}/intervene`, { text });
  },

  /** 团队任务板（tasks.json：执行计划 + 任务列表） */
  getTasks: async (
    id: string,
  ): Promise<{ plan: string | null; tasks: TeamTaskBoardItem[] }> => {
    const data = await api.get<TeamTasksDto>(`/v1/agent-teams/${id}/tasks`);
    return { plan: data?.plan ?? null, tasks: (data?.tasks ?? []).map(toTaskItem) };
  },

  /** 共识状态 */
  getConsensus: async (id: string): Promise<ConsensusState> => {
    const data = await api.get<TeamConsensusDto>(`/v1/agent-teams/${id}/consensus`);
    return toConsensus(data);
  },

  /** 关联用户任务（link-todo） */
  linkTodo: async (id: string, taskId: string, todoId: string): Promise<void> => {
    await api.post<void>(`/v1/agent-teams/${id}/tasks/${taskId}/link-todo`, {
      todo_id: todoId,
    });
  },

  /** 导出为自动化任务 */
  exportTask: async (id: string, taskId: string): Promise<string> => {
    const data = await api.post<{ ok: boolean; exported_task_id: string }>(
      `/v1/agent-teams/${id}/tasks/${taskId}/export`,
    );
    return data.exported_task_id;
  },
};

// ===== 智能生成的成员角色类型（镜像后端 MemberRole snake_case） =====

type MemberRoleFE = AgentTeamAgentConfig["agent_type"];
