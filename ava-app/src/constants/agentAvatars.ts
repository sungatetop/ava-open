// 子智能体 / 主智能体头像资源映射 —— 选型来源 assets/ava-logo-samples/subagents。
// 主智能体（Ava）与六类内置子智能体各用专属 chibi 头像；未收录的类型回退主头像。
// 资源落在 public/brand 与 public/avatars，按 Vite 静态服务根路径引用。

/** 主智能体头像（MessageItem 助手气泡 / TurnGroup 身份头）。 */
export const MAIN_AGENT_AVATAR = "/brand/ava-avatar.png";

/** 内置子智能体类型 → 头像（键与引擎 SpawnAgent 的 subagentType 枚举一致）。 */
export const SUBAGENT_AVATARS: Record<string, string> = {
  "general-purpose": "/avatars/general_purpose_agent_ava_002.png",
  explore: "/avatars/explore_agent_ava_002.png",
  plan: "/avatars/plan_agent_ava_002.png",
  worker: "/avatars/worker_agent_ava_002.png",
  "computer-use": "/avatars/computer_agent_ava_002.png",
  "builtin-browser": "/avatars/builtin_browser_agent_ava_002.png",
};

/** 子智能体类型 → 头像；未知类型回退主头像。 */
export function subagentAvatarUrl(subagentType?: string): string {
  if (!subagentType) return MAIN_AGENT_AVATAR;
  return SUBAGENT_AVATARS[subagentType] ?? MAIN_AGENT_AVATAR;
}

/** 派发类工具行（SpawnAgent/Worker/DelegateToExpert）→ 行首头像。
 *  SpawnAgent 按参数 subagentType 分型；Worker 固定执行者头像；
 *  DelegateToExpert（广场专家）暂用通用魔法棒头像兜底。 */
export function dispatchAvatarUrl(
  toolName: string,
  args?: Record<string, unknown> | null,
): string | undefined {
  switch (toolName) {
    case "SpawnAgent":
      return subagentAvatarUrl(
        typeof args?.subagentType === "string" ? args.subagentType : undefined,
      );
    case "Worker":
      return SUBAGENT_AVATARS.worker;
    case "DelegateToExpert":
      return SUBAGENT_AVATARS["general-purpose"];
    default:
      return undefined;
  }
}
