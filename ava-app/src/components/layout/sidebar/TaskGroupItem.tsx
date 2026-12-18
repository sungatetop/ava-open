import React from "react";
import { ChevronDown, ChevronRight, Clock, Loader2 } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import type { TaskGroup } from "./sidebarShared";

/** 定时任务组行：折叠展示同一任务的多次运行会话，展开后渲染运行行。 */
export function TaskGroupItem({
  group,
  expanded,
  containsActive,
  anyRunning,
  onToggle,
  children,
}: {
  group: TaskGroup;
  expanded: boolean;
  containsActive: boolean;
  anyRunning: boolean;
  onToggle: () => void;
  children: React.ReactNode;
}) {
  return (
    <div className="space-y-0.5">
      <Tooltip content={group.title} variant="multiline" side="top" wrapperClassName="block w-full">
        <button
          onClick={onToggle}
          className="group/tg flex w-full items-center gap-2 px-2 py-1.5 rounded-xs text-left transition-colors hover:bg-[var(--sidebar-hover-bg)]"
        >
          {expanded ? (
            <ChevronDown size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          ) : (
            <ChevronRight size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          )}
          <Clock
            size={14}
            className={`shrink-0 ${containsActive ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)] opacity-80 group-hover/tg:opacity-100"}`}
          />
          <span
            className={`min-w-0 flex-1 truncate text-13 leading-4 ${containsActive ? "font-medium text-[var(--color-accent)]" : "font-normal text-[var(--sidebar-strong)]"}`}
          >
            {group.title}
          </span>
          <span className="shrink-0 text-11 text-[var(--sidebar-soft-text)]">{group.sessions.length}</span>
          {anyRunning && (
            <Loader2 size={12} className={`animate-spin shrink-0 ${containsActive ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)]"}`} />
          )}
        </button>
      </Tooltip>
      {expanded && <div className="ml-2 space-y-0.5">{children}</div>}
    </div>
  );
}
