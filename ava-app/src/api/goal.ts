// Goal 目标状态 API（/v1/goal）。
// goal 按会话隔离：所有端点携带当前会话 id（`?session_id=`），后端据此解析
// `projects/<project-dir>/<session-id>/goal.json`，避免同工作区多会话同名目标互相覆盖。
import { api } from "./client";
import type { GoalCommand, GoalState } from "../types/goal";

/** 拼接会话维度的查询参数。 */
function withSession(path: string, sessionId?: string | null): string {
  if (!sessionId) return path;
  const sep = path.includes("?") ? "&" : "?";
  return `${path}${sep}session_id=${encodeURIComponent(sessionId)}`;
}

export const goalApi = {
  get: (sessionId?: string | null) =>
    api.get<{ goal: GoalState | null }>(withSession("/v1/goal", sessionId)),
  set: (objective: string, tokenBudget?: number, sessionId?: string | null) =>
    api.post<{ ok: boolean; goal: GoalState }>(withSession("/v1/goal", sessionId), {
      objective,
      token_budget: tokenBudget,
    }),
  /** 编辑现有目标：仅替换文案/预算，保留状态与计账。 */
  edit: (objective: string, tokenBudget?: number, sessionId?: string | null) =>
    api.post<{ ok: boolean; goal: GoalState }>(withSession("/v1/goal", sessionId), {
      objective,
      token_budget: tokenBudget,
      edit: true,
    }),
  command: (command: GoalCommand, sessionId?: string | null) =>
    api.post<{ ok: boolean; goal: GoalState }>(withSession("/v1/goal", sessionId), { command }),
  clear: (sessionId?: string | null) =>
    api.delete<{ ok: boolean }>(withSession("/v1/goal", sessionId)),
};
