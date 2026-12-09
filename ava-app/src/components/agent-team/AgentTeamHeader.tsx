import { Activity, ChevronLeft, Pause, Play, RotateCcw, PanelRight, Loader2 } from "lucide-react";
import type { AgentTeamStatus } from "../../types/agentTeam";
import type { AgentTeam } from "../../types/agentTeam";
import { teamStatusMeta } from "../../utils/teamStatus";
import { Tooltip } from "../common/Tooltip";

interface AgentTeamHeaderProps {
  team: AgentTeam;
  isRunning: boolean;
  isStopping: boolean;
  /** 团队面板标签是否处于前台（Canvas 打开且激活该标签） */
  isPanelActive: boolean;
  onBack: () => void;
  onStart: () => void;
  onStop: () => void;
  /** 打开/收起团队面板（Canvas 打开且面板在前台时收起，否则打开并切到该标签） */
  onTogglePanel: () => void;
}

/** 状态徽标图标（文案与配色统一取自 TEAM_STATUS_META）。 */
const STATUS_ICON: Record<AgentTeamStatus, React.ReactNode> = {
  running: <Activity size={12} className="animate-pulse" />,
  stopped: <Pause size={12} className="rotate-90" />,
  completed: <Activity size={12} />,
  pending: <Play size={12} />,
};

export function AgentTeamHeader({
  team,
  isRunning,
  isStopping,
  isPanelActive,
  onBack,
  onStart,
  onStop,
  onTogglePanel,
}: AgentTeamHeaderProps) {
  const meta = teamStatusMeta(team.status);
  const showStop = isRunning || isStopping;
  const showRestart = !isRunning && ["stopped", "completed"].includes(team.status);

  return (
    <div className="flex items-center justify-between px-6 h-14 bg-[var(--color-bg-hover)] border-b border-[var(--color-border-subtle)] shrink-0 theme-transition">
      <div className="flex items-center gap-4 min-w-0">
        <Tooltip content="返回列表" side="bottom">
          <button
            onClick={onBack}
            aria-label="返回列表"
            className="inline-flex items-center gap-1 rounded-md px-2 py-1.5 text-13 font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
          >
            <ChevronLeft size={15} />
            返回列表
          </button>
        </Tooltip>
        <h2 className="text-sm font-semibold text-[var(--color-text-primary)] truncate">
          {team.name}
        </h2>
        <span className={`flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-11 font-semibold tracking-wide border ${meta.badgeClass}`}>
          {STATUS_ICON[team.status]}
          {meta.label}
        </span>
        <div className="hidden md:flex items-center gap-2 text-11 text-[var(--color-text-tertiary)] font-semibold tracking-wide">
          <span>{team.agent_configs?.length ?? 0} 个智能体</span>
        </div>
      </div>

      <div className="flex items-center gap-2">
        {/* 控制按钮 */}
        <button
          onClick={showStop ? onStop : onStart}
          disabled={isStopping}
          className={`flex items-center gap-2 px-4 py-1.5 rounded-sm text-xs font-semibold transition-colors ${
            showStop ? "bg-[var(--color-error)] text-white hover:bg-[var(--color-error-hover)]" : "bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)]"
          } disabled:opacity-70`}
        >
          {isStopping ? (
            <Loader2 size={14} className="animate-spin" />
          ) : showStop ? (
            <Pause size={14} className="rotate-90" />
          ) : showRestart ? (
            <RotateCcw size={14} />
          ) : (
            <Play size={14} />
          )}
          {isStopping ? "正在停止" : showStop ? "停止团队" : showRestart ? "重新启动" : "启动团队"}
        </button>

        {/* 团队面板：Canvas 常驻标签（运行上下文/成员/任务板/共识 + 系统运行状态） */}
        <Tooltip content="团队面板" side="bottom">
          <button
            onClick={onTogglePanel}
            className={`p-2 rounded-sm border transition-colors ${
              isPanelActive
                ? "text-[var(--color-accent)] border-[var(--color-accent)]/30 bg-[var(--color-accent)]/10"
                : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] border-transparent"
            }`}
            aria-label={isPanelActive ? "收起团队面板" : "打开团队面板"}
            aria-pressed={isPanelActive}
          >
            <PanelRight size={16} />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
