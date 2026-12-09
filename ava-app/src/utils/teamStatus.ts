import type { AgentTeamStatus } from "../types/agentTeam";

/** 团队运行状态元数据（单一映射源）：中文标签 + 列表状态点 + 详情徽标样式。 */
export interface TeamStatusMeta {
  label: string;
  /** 状态点/文本色 */
  color: string;
  /** running 附带 ping 脉冲 */
  ping?: boolean;
  /** 详情头部徽标样式类 */
  badgeClass: string;
}

export const TEAM_STATUS_META: Record<AgentTeamStatus, TeamStatusMeta> = {
  pending: {
    label: "待启动",
    color: "var(--color-text-quaternary)",
    badgeClass:
      "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)] border-[var(--color-border-default)]",
  },
  running: {
    label: "运行中",
    color: "var(--tone-green)",
    ping: true,
    badgeClass:
      "bg-[var(--color-success-subtle)] text-[var(--color-success)] border-[var(--color-success-muted)]",
  },
  stopped: {
    label: "已停止",
    color: "var(--color-text-quaternary)",
    badgeClass:
      "bg-[var(--color-error-subtle)] text-[var(--color-error)] border-[var(--color-error-muted)]",
  },
  completed: {
    label: "已完成",
    color: "var(--color-accent)",
    badgeClass:
      "bg-[var(--color-accent-subtle)] text-[var(--color-accent)] border-[var(--color-accent-muted)]",
  },
};

/** 读取状态元数据（未知值回退 pending，避免后端新增状态导致渲染崩溃）。 */
export function teamStatusMeta(status: AgentTeamStatus | string): TeamStatusMeta {
  return TEAM_STATUS_META[status as AgentTeamStatus] ?? TEAM_STATUS_META.pending;
}

/** 读取状态中文标签（未知值原样返回，避免误吞后端新增状态）。 */
export function teamStatusLabel(status: AgentTeamStatus | string): string {
  return TEAM_STATUS_META[status as AgentTeamStatus]?.label ?? status;
}
