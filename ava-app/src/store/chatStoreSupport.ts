// chatStore 的本地偏好与会话支持工具（纯移动自 chatStore.ts，逻辑不变）：
// localStorage 偏好键与读写、思考强度档位、智能体切换记忆与绑定、
// 默认工作空间读取、历史分页窗口常量。无组件、无 store 依赖。
import { sessionsApi, SessionDto } from "../api/sessions";
import type { ReasoningEffort } from "../api/models";
import type { ActiveAgentInfo, AgentDef } from "../types/agent";

export const CURRENT_WORKSPACE_KEY = "ava.current.workspaceId";
/** 与 UserSettings（个人中心-工作目录）共享同一 localStorage 键，读取其 defaultWorkspace。 */
const USER_PREFS_KEY = "ava.user.workspace";
/** 上次显式切换的智能体（新会话默认沿用；空串 = 主智能体 Ava）。 */
const LAST_AGENT_KEY = "ava.current.agentType";
/** 对话输入区思考强度档位（全局 UI 偏好，跨会话/重启保留；"default" = 跟随模型 caps）。 */
export const REASONING_EFFORT_KEY = "ava.current.reasoningEffort";
export type ReasoningEffortChoice = "default" | ReasoningEffort;

/** 读取输入区思考强度档位（非法值回退 default）。 */
export function loadReasoningEffort(): ReasoningEffortChoice {
  try {
    const raw = localStorage.getItem(REASONING_EFFORT_KEY);
    return raw === "off" ||
      raw === "low" ||
      raw === "medium" ||
      raw === "high" ||
      raw === "xhigh" ||
      raw === "max"
      ? raw
      : "default";
  } catch {
    return "default";
  }
}

/** 读取上次显式切换的智能体（新会话默认智能体记忆）。 */
function loadLastAgentType(): string | null {
  try {
    return localStorage.getItem(LAST_AGENT_KEY) || null;
  } catch {
    return null;
  }
}

/** 持久化上次显式切换的智能体（null = 主智能体，记为空串）。 */
export function saveLastAgentType(agentType: string | null): void {
  try {
    localStorage.setItem(LAST_AGENT_KEY, agentType ?? "");
  } catch {
    /* 持久化失败静默忽略（记忆为体验增强，不阻塞切换） */
  }
}

/**
 * 新会话默认智能体记忆：把上次显式切换的选择绑定到新会话（initChat 空会话 /
 * createNewSession 共用）。绑定失败（如专家已删除）静默回退主智能体；成功时
 * 回填 `created.agent_type` 供会话列表徽标。
 */
export async function bindRememberedAgent(created: SessionDto): Promise<ActiveAgentInfo> {
  const lastAgentType = loadLastAgentType();
  if (!lastAgentType) return toActiveAgent(null);
  try {
    const res = await sessionsApi.setAgent(created.id, lastAgentType);
    created.agent_type = res.agent?.agent_type;
    return toActiveAgent(res.agent);
  } catch {
    return toActiveAgent(null);
  }
}

export function loadCurrentWorkspaceId(): string | null {
  try {
    return localStorage.getItem(CURRENT_WORKSPACE_KEY);
  } catch {
    return null;
  }
}

/** AgentDef（广场专家）→ 会话激活智能体视图；null = 主智能体 Ava。 */
export function toActiveAgent(agent: AgentDef | null): ActiveAgentInfo {
  return agent
    ? {
        agentType: agent.agent_type,
        agentName: agent.agent_name,
        avatar: agent.avatar ?? null,
        isMain: false,
      }
    : { agentType: null, agentName: "Ava", avatar: null, isMain: true };
}

/** 读取个人中心配置的「默认打开的工作区路径」，用于初始化当前工作空间。 */
export function loadDefaultWorkspacePath(): string | null {
  try {
    const raw = localStorage.getItem(USER_PREFS_KEY);
    if (!raw) return null;
    const prefs = JSON.parse(raw) as { defaultWorkspace?: string };
    return prefs.defaultWorkspace?.trim() || null;
  } catch {
    return null;
  }
}

/** 历史分页每页轮次（user 消息开启一轮，单轮已含折叠的工具/notice 流水；
 *  后端按完整轮次返回并 clamp 1..50）。按消息条数分页会把一页限在一轮内
 *  且割裂轮次边界，故单位为轮。 */
export const TURNS_PER_PAGE = 10;
