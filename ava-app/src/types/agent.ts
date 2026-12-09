// 智能体广场类型定义（镜像后端 ava-server::agents::AgentDef）。
// 核心概念：子智能体 = 系统提示词 + 可选工具集，与主智能体无本质差别，运行于同一 Engine。
// 系统提示词由结构化字段（name/role/background/traits）编译生成，无独立 system_prompt 覆盖字段。

export type AgentSource = "builtin" | "user" | "project";

export interface AgentDef {
  id: string;
  agent_type: string;
  agent_name: string;
  agent_role: string;
  agent_background: string;
  traits: string[];
  domain?: string | null;
  avatar?: string | null;
  skills: string[];
  tools: string[];
  when_to_use?: string | null;
  source: AgentSource;
  created_at: string;
}

export interface AgentInput {
  agent_name: string;
  agent_role: string;
  agent_background: string;
  traits: string[];
  domain?: string | null;
  avatar?: string | null;
  skills: string[];
  tools: string[];
  when_to_use?: string | null;
}

/** GET /v1/agents/{type} 详情响应：AgentDef + 编译后系统提示词。 */
export interface AgentDetail extends AgentDef {
  system_prompt: string;
}

/** 当前会话绑定的主线程智能体（会话级；`isMain` = 默认主智能体 Ava）。 */
export interface ActiveAgentInfo {
  /** 绑定的广场智能体 agent_type（null = 主智能体）。 */
  agentType: string | null;
  agentName: string;
  avatar?: string | null;
  isMain: boolean;
}
