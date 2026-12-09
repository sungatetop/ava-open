// Goal 目标状态类型（镜像 ava_transcript::goal 的序列化契约）。

export type GoalStatus =
  | "active"
  | "paused"
  | "blocked"
  | "budget_limited"
  | "max_turns"
  | "complete";

export interface GoalState {
  objective: string;
  status: GoalStatus;
  token_budget: number | null;
  tokens_used: number;
  start_time_ms: number;
  paused_at_ms: number | null;
  accumulated_active_ms: number;
  blocked_attempts: number;
  last_block_reason: string | null;
  created_at_ms: number;
  updated_at_ms: number;
  turns_executed: number;
}

export type GoalCommand = "pause" | "resume" | "complete" | "continue";

/** 自动延续轮次上限（镜像 ava_transcript::goal::MAX_GOAL_TURNS，达到转 max_turns）。 */
export const GOAL_MAX_TURNS = 150;

export const GOAL_COMMANDS: GoalCommand[] = ["pause", "resume", "complete", "continue"];

/** 目标状态的中文标签（用于 UI 展示）。 */
export const GOAL_STATUS_LABELS: Record<GoalStatus, string> = {
  active: "进行中",
  paused: "已暂停",
  blocked: "已阻塞",
  budget_limited: "预算受限",
  max_turns: "已达最大轮次",
  complete: "已完成",
};
