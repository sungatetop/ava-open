import type { TeamTaskBoardItem, TeamTaskStatus } from "../../types/agentTeam";

// 任务板最大保留项数
export const TASK_BOARD_MAX_ITEMS = 50;

/**
 * 看板列 = tasks.json 的任务状态机（TeamTaskStatus：todo / in_progress / done）。
 * 审核结果（approved / rejected）作为卡片徽标叠加展示，不单独成列。
 */
export type KanbanPhase = TeamTaskStatus;

export interface TaskBoardPhaseMeta {
  label: string;
  /** Tailwind 色系标识，用于头标背景与边框 */
  colorClass: string;
  /** 用于卡片左侧色条 */
  barClass: string;
}

// 状态元数据：待办=蓝、进行中=橙、已完成=绿（消费语义状态 token，亮/暗主题自动适配）
const PHASE_META: Record<KanbanPhase, TaskBoardPhaseMeta> = {
  todo: { label: "待办", colorClass: "text-[var(--color-info)] bg-[var(--color-info-subtle)] border-[var(--color-info-muted)]", barClass: "bg-[var(--color-info)]" },
  in_progress: { label: "进行中", colorClass: "text-[var(--color-warning)] bg-[var(--color-warning-subtle)] border-[var(--color-warning-muted)]", barClass: "bg-[var(--color-warning)]" },
  done: { label: "已完成", colorClass: "text-[var(--color-success)] bg-[var(--color-success-subtle)] border-[var(--color-success-muted)]", barClass: "bg-[var(--color-success)]" },
};

// 看板列顺序
export const KANBAN_COLUMN_PHASES: KanbanPhase[] = ["todo", "in_progress", "done"];

export function getTaskBoardPhaseMeta(phase: KanbanPhase): TaskBoardPhaseMeta {
  return PHASE_META[phase];
}

/** 审核徽标文案（review_status 仅 approved / rejected 时展示）。 */
export function reviewStatusLabel(reviewStatus: TeamTaskBoardItem["review_status"]): string | null {
  if (reviewStatus === "approved") return "已通过";
  if (reviewStatus === "rejected") return "需返工";
  return null;
}

/** 将任务板按状态分组，用于看板列渲染。 */
export function groupTaskBoardByPhase(
  taskBoard: TeamTaskBoardItem[],
): Record<KanbanPhase, TeamTaskBoardItem[]> {
  const grouped: Record<KanbanPhase, TeamTaskBoardItem[]> = {
    todo: [],
    in_progress: [],
    done: [],
  };
  taskBoard.forEach((item) => {
    if (grouped[item.status]) grouped[item.status].push(item);
  });
  return grouped;
}

/** 计算任务板统计：各状态数量与完成率。 */
export function getTaskBoardStats(taskBoard: TeamTaskBoardItem[]): {
  total: number;
  completed: number;
  completionRate: number; // 0-100
  byPhase: Record<KanbanPhase, number>;
} {
  const byPhase: Record<KanbanPhase, number> = { todo: 0, in_progress: 0, done: 0 };
  taskBoard.forEach((item) => {
    if (byPhase[item.status] !== undefined) byPhase[item.status] += 1;
  });
  const total = taskBoard.length;
  const completed = byPhase.done;
  const completionRate = total > 0 ? Math.round((completed / total) * 100) : 0;
  return { total, completed, completionRate, byPhase };
}
