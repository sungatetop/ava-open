// 创建智能体团队弹窗的静态元数据与角色校验逻辑（纯移动自 CreateAgentTeamModal.tsx，逻辑不变）。
// TEAM_TYPES 含 JSX 图标，故使用 .tsx。

import { Scale, GraduationCap, Lightbulb, Users, Workflow } from "lucide-react";
import type { AgentTeamAgentConfig, AgentTeamType, AgentType } from "../../types/agentTeam";

// ---- 团队形态元数据（图标 + 中文名 + 描述 + 语义色）----
interface TeamTypeMeta {
  type: AgentTeamType;
  label: string;
  desc: string;
  icon: React.ReactNode;
  color: string; // token 变量名
}

export const TEAM_TYPES: TeamTypeMeta[] = [
  {
    type: "brainstorm",
    label: "头脑风暴",
    desc: "多成员自由发散，收敛为共识创意",
    icon: <Lightbulb size={18} />,
    color: "var(--color-warning)",
  },
  {
    type: "debate",
    label: "结构化辩论",
    desc: "正反方观点碰撞，主持人裁决",
    icon: <Scale size={18} />,
    color: "var(--color-info)",
  },
  {
    type: "socratic",
    label: "苏格拉底教学",
    desc: "导师提问引导，学生逐步领悟",
    icon: <GraduationCap size={18} />,
    color: "var(--color-success)",
  },
  {
    type: "meeting",
    label: "模拟会议",
    desc: "多角色研讨，产出会议纪要",
    icon: <Users size={18} />,
    color: "var(--color-accent)",
  },
  {
    type: "collaboration",
    label: "多智能体协作",
    desc: "规划者拆解，工作者并行执行",
    icon: <Workflow size={18} />,
    color: "var(--color-reasoning)",
  },
];

// ---- 角色元数据 ----
export const AGENT_TYPES: { type: AgentType; label: string }[] = [
  { type: "planner", label: "规划者" },
  { type: "worker", label: "工作者" },
  { type: "moderator", label: "主持者" },
  { type: "participant", label: "参与者" },
  { type: "observer", label: "观察者" },
];

// 各团队形态的角色要求（提示文案）。与后端 TeamMode::role_requirements()
// （ava-server/src/agent_team/model.rs）逐项镜像，后端校验为唯一权威。
export const MODE_REQUIREMENTS: Record<AgentTeamType, string> = {
  debate: "需 ≥1 主持者 + ≥2 参与者",
  socratic: "需 ≥1 主持者 + ≥1 参与者",
  brainstorm: "需 ≥2 参与者",
  meeting: "需 ≥1 规划者 + ≥1 主持者 + ≥1 参与者",
  collaboration: "需 ≥1 规划者 + ≥1 参与者",
};

/** 校验角色组合是否满足形态要求（镜像后端 validate_role_composition 的检查顺序）；
 *  返回错误信息，无则返回 null。 */
export function validateRoleComposition(
  teamType: AgentTeamType,
  configs: AgentTeamAgentConfig[],
): string | null {
  const types = configs.map((c) => c.agent_type);
  const count = (t: AgentType) => types.filter((x) => x === t).length;
  switch (teamType) {
    case "debate":
      if (count("moderator") < 1) return "需要至少 1 名主持者";
      if (count("participant") < 2) return "需要至少 2 名参与者";
      break;
    case "socratic":
      if (count("moderator") < 1) return "需要至少 1 名主持者";
      if (count("participant") < 1) return "需要至少 1 名参与者";
      break;
    case "brainstorm":
      if (count("participant") < 2) return "需要至少 2 名参与者";
      break;
    case "meeting":
      if (count("planner") < 1) return "需要至少 1 名规划者";
      if (count("moderator") < 1) return "需要至少 1 名主持者";
      if (count("participant") < 1) return "需要至少 1 名参与者";
      break;
    case "collaboration":
      if (count("planner") < 1) return "需要至少 1 名规划者";
      if (count("participant") < 1) return "需要至少 1 名参与者";
      break;
  }
  return null;
}

/** 按广场职能标签推荐团队角色（减少手动下拉；未命中关键词归为参与者）。 */
export function recommendAgentRole(agentRole: string): AgentType {
  const r = agentRole.trim().toLowerCase();
  if (
    /规划|计划|统筹|架构|拆解|主管|总监|经理|首席|负责人|指挥|主任|planner|manager|director|chief|lead/.test(
      r,
    )
  )
    return "planner";
  if (/主持|协调|仲裁|评审|审核|裁判|moderator|judge|review/.test(r))
    return "moderator";
  return "participant";
}

export const STEPS = ["基础设置", "成员选择", "策略确认"];
