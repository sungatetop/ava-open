// Goal 目标类型（镜像 ava_harness::transcript::goal 的 v:2 线上契约）。
// 权威 = 会话绑定 transcript 的 v:2 事件流；快照带 `revision`，每次变更 +1，
// 命令回传 `ref`（`{id, revision}`）即 CAS 乐观并发锚点。

/** 目标相位（v:2 唯一状态机；v:1 的 disarmed / max_turns 已随计账模型拆除）。 */
export type GoalPhase = "active" | "paused" | "blocked" | "complete";

/** 阻塞原因：`code` 机器分类（模型自报 / 轮次耗尽等），`message` 人话说明。 */
export interface GoalBlockedReason {
  code: string;
  message: string;
}

/** 目标快照（服务端权威投影）。 */
export interface GoalSnapshot {
  id: string;
  revision: number;
  objective: string;
  phase: GoalPhase;
  /** 自动续跑轮次上限（round cap，非资源预算）。 */
  max_goal_rounds: number;
  blocked_reason?: GoalBlockedReason | null;
}

/** CAS 引用：命令/编辑/清除回传，服务端与当前目标不符即 409。 */
export interface GoalRef {
  id: string;
  revision: number;
}

/** 状态迁移命令（恢复统一走 `resume`：active / paused / blocked → active）。 */
export type GoalCommand = "pause" | "resume" | "complete";

/** 默认轮次上限（镜像 `MAX_GOAL_ROUNDS_DEFAULT`）。 */
export const GOAL_MAX_ROUNDS_DEFAULT = 256;

export const GOAL_COMMANDS: GoalCommand[] = ["pause", "resume", "complete"];

/** 目标相位的中文标签（用于 UI 展示）。 */
export const GOAL_PHASE_LABELS: Record<GoalPhase, string> = {
  active: "进行中",
  paused: "已暂停",
  blocked: "已阻塞",
  complete: "已完成",
};
