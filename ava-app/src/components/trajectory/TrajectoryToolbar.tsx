// 轨迹工具栏（对齐 dsh TrajectoryToolbar）：时长投影 / 时刻列 / 轮次全折叠 / 调用全折叠 / 搜索框。
// 全部为原生 button（键盘可达），aria-pressed 表达开关态。
import { Clock, Search } from "lucide-react";
import { Tooltip } from "../common/Tooltip";

export function TrajectoryToolbar({
  actualDuration,
  onToggleDuration,
  actualTime,
  onToggleTime,
  collapseTurns,
  onToggleTurns,
  collapseCalls,
  onToggleCalls,
  searchQuery,
  onSearchChange,
}: {
  /** 时间线按真实时长投影（false = 等宽序列，对齐 dsh 默认）。 */
  actualDuration: boolean;
  onToggleDuration: () => void;
  /** 耗时列显示墙钟时刻（false = 相对偏移）。 */
  actualTime: boolean;
  onToggleTime: () => void;
  collapseTurns: boolean;
  onToggleTurns: () => void;
  collapseCalls: boolean;
  onToggleCalls: () => void;
  searchQuery: string;
  onSearchChange: (v: string) => void;
}) {
  const toggleCls = (active: boolean) =>
    `flex h-5 items-center gap-1 rounded-sm px-1.5 text-12 transition-colors ${
      active
        ? "bg-[var(--color-bg-hover)] text-[var(--color-text-primary)]"
        : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
    }`;

  return (
    <div role="toolbar" aria-label="轨迹工具栏" className="flex h-8 shrink-0 items-center gap-2 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-2">
      <Tooltip content={actualDuration ? "切换为等宽序列（每事件等宽）" : "切换为实际时长（按真实耗时）"} side="bottom">
        <button
          type="button"
          onClick={onToggleDuration}
          aria-pressed={actualDuration}
          className={toggleCls(actualDuration)}
        >
          <Clock size={11} />
          时长
        </button>
      </Tooltip>
      <Tooltip content={actualTime ? "耗时列显示相对偏移" : "耗时列显示墙钟时刻"} side="bottom">
        <button
          type="button"
          onClick={onToggleTime}
          aria-pressed={actualTime}
          className={toggleCls(actualTime)}
        >
          时刻
        </button>
      </Tooltip>
      <Tooltip content={collapseTurns ? "展开所有轮次" : "收起所有轮次"} side="bottom">
        <button
          type="button"
          onClick={onToggleTurns}
          aria-pressed={collapseTurns}
          className={toggleCls(collapseTurns)}
        >
          <span className="text-13 leading-none">{collapseTurns ? "⊞" : "⊟"}</span>
          轮次
        </button>
      </Tooltip>
      <Tooltip content={collapseCalls ? "展开所有调用" : "收起所有调用"} side="bottom">
        <button
          type="button"
          onClick={onToggleCalls}
          aria-pressed={collapseCalls}
          className={toggleCls(collapseCalls)}
        >
          <span className="text-13 leading-none">{collapseCalls ? "⊞" : "⊟"}</span>
          调用
        </button>
      </Tooltip>
      <div
        className="ml-auto flex h-[22px] min-w-[84px] flex-1 items-center gap-1 rounded-sm border border-[var(--color-border-strong)] px-1.5 text-[var(--color-text-tertiary)] transition-colors focus-within:border-[var(--color-border-focus)]"
        style={{ flex: "0 1 164px", height: 22 }}
      >
        <Search size={11} className="shrink-0" />
        <input
          type="search"
          className="min-w-0 w-full bg-transparent text-12 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
          aria-label="搜索轨迹"
          placeholder="搜索"
          value={searchQuery}
          onChange={(e) => onSearchChange(e.target.value)}
        />
      </div>
    </div>
  );
}
