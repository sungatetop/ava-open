import type { AgentDef, AgentInput } from "../../types/agent";

/** 实体 → 表单输入（编辑/创建共用）。前端只做数据管理：字段与后端 AgentDef 对齐，
 *  tools 不在 UI 编辑，仅透传保持后端兼容；系统提示词由后端编译，前端无此字段。 */
export function toInput(a: AgentDef): AgentInput {
  return {
    agent_name: a.agent_name,
    agent_role: a.agent_role,
    agent_background: a.agent_background,
    traits: a.traits,
    domain: a.domain ?? null,
    avatar: a.avatar ?? null,
    skills: a.skills,
    tools: a.tools,
    when_to_use: a.when_to_use ?? null,
  };
}

/** 创建表单初始值。 */
export const EMPTY_INPUT: AgentInput = {
  agent_name: "",
  agent_role: "",
  agent_background: "",
  traits: [],
  domain: null,
  avatar: null,
  skills: [],
  tools: [],
  when_to_use: null,
};
