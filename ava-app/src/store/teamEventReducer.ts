// 团队详情事件归约器（纯函数）：把团队 WS 的 notice 事件折叠进单一详情状态。
//
// 覆盖后端全部 notice kind（TeamStatus / team_member_event / team_member_message /
// team_member_resync / team_god_input / team_deliverables / team_direct_message /
// team_system_notice），需要异步补数的分支不在此发起请求，而是返回 effect 标签由
// store 层执行，从而保证 reducer 可单测、无副作用。

import { BACKEND_STATUS_MAP } from "../api/agentTeams";
import type { Message } from "../types/chat";
import type { EngineEvent } from "../types/engine";
import type {
  AgentTeam,
  ConsensusState,
  TeamTaskBoardItem,
} from "../types/agentTeam";
import { applyMemberEvent } from "./teamEventApplier";

/** 团队详情页单一状态：组件只读此结构，不再持有十余个 useState。 */
export interface TeamDetailState {
  team: AgentTeam | null;
  messages: Message[];
  isLoading: boolean;
  isRunning: boolean;
  isStopping: boolean;
  logs: string[];
  /** 当前发言成员（TeamStatus active_member / 最新成员事件）。 */
  activeAgentId: string | null;
  /** 运行中活跃成员名单（null = 全员参与/非运行中）。 */
  activeMemberIds: string[] | null;
  currentTurn: number;
  teamPlan: string | null;
  taskBoard: TeamTaskBoardItem[];
  consensus: ConsensusState | null;
}

export const initialTeamDetailState: TeamDetailState = {
  team: null,
  messages: [],
  isLoading: true,
  isRunning: false,
  isStopping: false,
  logs: [],
  activeAgentId: null,
  activeMemberIds: null,
  currentTurn: 0,
  teamPlan: null,
  taskBoard: [],
  consensus: null,
};

/** 归约后需要 store 层执行的异步补数动作。 */
export type TeamNoticeEffect = "refresh_tasks" | "resync_load";

/** 团队 WS notice（text 为 JSON 字符串载荷）。 */
export interface TeamNotice {
  kind: string;
  text: string;
}

export interface TeamNoticeResult {
  state: TeamDetailState;
  effects: TeamNoticeEffect[];
}

/** 落定全部挂起的成员流式消息（运行边界：旧轮 delta 不得续写进新轮）。 */
function settlePending(messages: Message[]): Message[] {
  let changed = false;
  const next = messages.map((m) => {
    if (m.role === "assistant" && m.pending) {
      changed = true;
      return { ...m, pending: false };
    }
    return m;
  });
  return changed ? next : messages;
}

let seq = 0;
function wsId(prefix: string, length: number): string {
  seq += 1;
  return `${prefix}-${Date.now()}-${length}-${seq}`;
}

function parse<T>(text: string): T | null {
  try {
    return JSON.parse(text) as T;
  } catch {
    return null;
  }
}

/** 追加一条 notice 消息（交付宣告 / 定向消息 / 用户消息共用形态）。 */
function appendNoticeMessage(
  messages: Message[],
  notice: NonNullable<Message["notice"]>,
  sender: string | undefined,
  idPrefix: string,
  memberId?: string,
): Message[] {
  return [
    ...messages,
    {
      id: wsId(idPrefix, messages.length),
      role: "notice",
      content: notice.text,
      notice,
      sender,
      // 成员归属：团队消息视图的「聚焦成员」按 subagent.agent_id 过滤，
      // 协调面 notice 必须携带该字段才能被成员筛选命中。
      ...(memberId ? { subagent: { label: sender ?? memberId, agent_id: memberId } } : {}),
      timestamp: new Date().toISOString(),
    } as Message,
  ];
}

function reduceTeamStatus(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{
    team_id: string;
    status: string;
    turn?: number;
    active_member?: string;
    active_members?: string[];
  }>(text);
  if (!payload) return { state, effects: [] };

  const running = payload.status === "running";
  const mapped = BACKEND_STATUS_MAP[payload.status] ?? "pending";
  const next: TeamDetailState = {
    ...state,
    isRunning: running,
    team: state.team && state.team.status !== mapped ? { ...state.team, status: mapped } : state.team,
    // 后端已确认停止/结束 → 复位「正在停止」按钮态。
    isStopping: running ? state.isStopping : false,
    // 仅在启动（turn=0）与非运行态广播时落定遗留流式消息；轮内 running 广播
    //（publish_progress，turn>=1）不影响。
    messages: !running || payload.turn === 0 ? settlePending(state.messages) : state.messages,
    currentTurn: payload.turn ?? state.currentTurn,
    activeAgentId: payload.active_member ?? state.activeAgentId,
    // 活跃成员名单：启动（turn=0）与扩员广播携带 active_members；非运行态复位全员。
    activeMemberIds: !running
      ? null
      : payload.turn === 0 || payload.active_members
        ? (payload.active_members ?? null)
        : state.activeMemberIds,
    logs: [...state.logs, `>>> 团队状态：${payload.status} (轮次: ${payload.turn ?? 0})`],
  };

  return { state: next, effects: [] };
}

function reduceMemberEvent(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{
    member_id: string;
    name: string;
    turn?: number;
    event: EngineEvent;
  }>(text);
  if (!payload) return { state, effects: [] };

  const messages = applyMemberEvent(
    state.messages,
    payload.member_id,
    payload.name,
    payload.event,
    payload.turn ?? 0,
  );
  const effects: TeamNoticeEffect[] = [];
  if (payload.event.type === "tool_end" && !payload.event.is_error) {
    const name = payload.event.name;
    if (name.startsWith("TeamTask") || name.startsWith("Consensus")) {
      effects.push("refresh_tasks");
    }
  }
  return {
    state: { ...state, messages, activeAgentId: payload.member_id },
    effects,
  };
}

function reduceMemberMessage(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{
    member_id: string;
    name: string;
    text: string;
    phase?: "thinking" | "final";
    thinking?: string;
    turn?: number;
  }>(text);
  if (!payload) return { state, effects: [] };
  if (payload.phase === "thinking" && !payload.text.trim()) {
    return { state, effects: [] };
  }

  const label = payload.name || payload.member_id;
  const teamTurn = { teamTurn: payload.turn ?? 0 };
  const messages = [...state.messages];
  let settled = false;
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.role === "assistant" && m.pending && m.subagent?.agent_id === payload.member_id) {
      messages[i] = { ...m, content: payload.text, pending: false, ...teamTurn };
      settled = true;
      break;
    }
  }
  if (!settled) {
    messages.push({
      id: wsId(`member-${payload.member_id}`, messages.length),
      role: "assistant",
      content: payload.text,
      sender: label,
      ...teamTurn,
      ...(payload.thinking ? { thinking: payload.thinking } : {}),
      subagent: { label, agent_id: payload.member_id },
      timestamp: new Date().toISOString(),
    });
  }
  return { state: { ...state, messages, activeAgentId: payload.member_id }, effects: [] };
}

/** 用户消息（成员化）：与主界面对话一致的用户气泡，运行中/停止态同构。 */
function reduceUserMessage(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{ text?: string }>(text);
  if (!payload?.text) return { state, effects: [] };
  return {
    state: {
      ...state,
      messages: [
        ...state.messages,
        {
          id: wsId("user-msg", state.messages.length),
          role: "user",
          content: payload.text,
          timestamp: new Date().toISOString(),
        } as Message,
      ],
    },
    effects: [],
  };
}

function reduceGodInput(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{ text?: string }>(text);
  if (!payload?.text) return { state, effects: [] };
  return {
    state: {
      ...state,
      messages: [
        ...state.messages,
        {
          id: wsId("god-ws", state.messages.length),
          role: "user",
          content: payload.text,
          timestamp: new Date().toISOString(),
        } as Message,
      ],
    },
    effects: [],
  };
}

/** 系统提示（定向启动 / 主题 / 扩员）：notice(kind=system)，沿用投影同构形态。 */
function reduceSystemNotice(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{ text?: string }>(text);
  if (!payload?.text) return { state, effects: [] };
  return {
    state: {
      ...state,
      messages: appendNoticeMessage(
        state.messages,
        { kind: "system", text: payload.text },
        undefined,
        "team-system",
      ),
    },
    effects: [],
  };
}

function reduceDeliverables(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{ member_id?: string; name?: string }>(text);
  if (!payload) return { state, effects: [] };
  return {
    state: {
      ...state,
      messages: appendNoticeMessage(
        state.messages,
        { kind: "team_deliverables", text },
        payload.name || payload.member_id,
        `team-deliv-${payload.member_id ?? "unknown"}`,
        payload.member_id,
      ),
    },
    effects: [],
  };
}

function reduceDirectMessage(
  state: TeamDetailState,
  text: string,
): TeamNoticeResult {
  const payload = parse<{ sender_id?: string; sender_name?: string }>(text);
  if (!payload) return { state, effects: [] };
  return {
    state: {
      ...state,
      messages: appendNoticeMessage(
        state.messages,
        { kind: "team_direct_message", text },
        payload.sender_name || payload.sender_id,
        `team-direct-${payload.sender_id ?? "unknown"}`,
        payload.sender_id,
      ),
    },
    effects: [],
  };
}

/** 归约单条团队 notice；未知 kind 原样返回（不吞后端新增事件）。 */
export function applyTeamNotice(
  state: TeamDetailState,
  notice: TeamNotice,
): TeamNoticeResult {
  switch (notice.kind) {
    case "TeamStatus":
      return reduceTeamStatus(state, notice.text);
    case "team_member_resync":
      // 服务端广播 Lagged 丢帧后的自愈：全量重拉，覆盖丢失的 delta 区间。
      return { state, effects: ["resync_load"] };
    case "team_member_event":
      return reduceMemberEvent(state, notice.text);
    case "team_member_message":
      return reduceMemberMessage(state, notice.text);
    case "team_user_message":
      return reduceUserMessage(state, notice.text);
    case "team_god_input":
      return reduceGodInput(state, notice.text);
    case "team_deliverables":
      return reduceDeliverables(state, notice.text);
    case "team_direct_message":
      return reduceDirectMessage(state, notice.text);
    case "team_system_notice":
      return reduceSystemNotice(state, notice.text);
    default:
      return { state, effects: [] };
  }
}
