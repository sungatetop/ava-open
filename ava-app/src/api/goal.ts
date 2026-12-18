// Goal 目标状态 API（/v1/goal）。
// goal 按会话隔离：所有端点携带当前会话 id（`?session_id=`），后端据此定位
// 会话绑定的 transcript（v:2 事件流为唯一权威）。
//
// 并发语义：每次响应都带 `ref`（`{id, revision}`），把它回传给下一次命令即
// CAS 期望引用——目标在此期间被别处改过则 409（前端提示「已刷新，请重试」）。
import { api } from "./client";
import type { GoalCommand, GoalRef, GoalSnapshot } from "../types/goal";

/** 拼接会话维度的查询参数。 */
function withSession(path: string, sessionId?: string | null): string {
  if (!sessionId) return path;
  const sep = path.includes("?") ? "&" : "?";
  return `${path}${sep}session_id=${encodeURIComponent(sessionId)}`;
}

/** 目标响应（`goal: null` = 无目标 / 已清除；`ref` 为下一次 CAS 锚点）。 */
export interface GoalResponse {
  ok: boolean;
  goal: GoalSnapshot | null;
  ref: GoalRef | null;
}

export const goalApi = {
  get: (sessionId?: string | null) =>
    api.get<GoalResponse>(withSession("/v1/goal", sessionId)),
  /** 新建目标（对已完成目标覆盖开启新一轮）。 */
  set: (objective: string, maxGoalRounds?: number, ref?: GoalRef | null, sessionId?: string | null) =>
    api.post<GoalResponse>(withSession("/v1/goal", sessionId), {
      objective,
      max_goal_rounds: maxGoalRounds,
      ref: ref ?? undefined,
    }),
  /** 编辑现有目标：仅替换文案，保留相位与轮次。 */
  edit: (objective: string, ref?: GoalRef | null, sessionId?: string | null) =>
    api.post<GoalResponse>(withSession("/v1/goal", sessionId), {
      objective,
      edit: true,
      ref: ref ?? undefined,
    }),
  /** 状态迁移（pause / resume / complete）。 */
  command: (command: GoalCommand, ref?: GoalRef | null, sessionId?: string | null) =>
    api.post<GoalResponse>(withSession("/v1/goal", sessionId), {
      command,
      ref: ref ?? undefined,
    }),
  /** 清除目标（query 中的 `ref` 为 JSON 编码的 CAS 引用）。 */
  clear: (ref?: GoalRef | null, sessionId?: string | null) =>
    api.delete<GoalResponse>(
      withSession(
        ref ? `/v1/goal?ref=${encodeURIComponent(JSON.stringify(ref))}` : "/v1/goal",
        sessionId,
      ),
    ),
};
