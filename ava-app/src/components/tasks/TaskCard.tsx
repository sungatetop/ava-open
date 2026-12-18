import { CalendarClock, Pause, Pencil, Play, Trash2 } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { ScheduledTask } from "../../types/task";
import { cronTooltip, describeCron, toneTileStyle } from "./taskShared";

/** 状态显示：彩点着色文本 + 图标 tile 配色（口径对齐团队页/编排页 STATUS_META）。 */
function statusInfo(task: ScheduledTask, isRunning: boolean): {
  label: string;
  color: string;
  ping?: boolean;
  title?: string;
  tileBg: string;
  tileColor: string;
} {
  if (!task.enabled)
    return {
      label: "已暂停", color: "var(--color-text-quaternary)",
      tileBg: "var(--color-bg-active)", tileColor: "var(--color-text-quaternary)",
    };
  if (isRunning)
    return {
      label: "运行中", color: "var(--tone-green)", ping: true,
      tileBg: "var(--tone-green-subtle)", tileColor: "var(--tone-green)",
    };
  if (task.status === "Success")
    return {
      label: "上次成功", color: "var(--color-accent)",
      tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
    };
  if (typeof task.status === "object" && "Failed" in task.status)
    return {
      label: "失败", color: "var(--color-error)", title: task.status.Failed,
      tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
    };
  return {
    label: "空闲", color: "var(--color-text-quaternary)",
    tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
  };
}

/** 短格式时间（MM-DD HH:mm），用于卡片 meta 行。 */
function formatShort(iso: string | null): string {
  if (!iso) return "从未执行";
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 自动化任务卡片：统一卡片语言（状态彩点 + hover 淡入操作组 + 点分隔 meta）。 */
export function TaskCard({
  task,
  isRunning,
  onToggle,
  onRun,
  onEdit,
  onDelete,
}: {
  task: ScheduledTask;
  isRunning: boolean;
  onToggle: () => void;
  onRun: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const info = statusInfo(task, isRunning);
  const open = () => onEdit();
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={open}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          open();
        }
      }}
      className="group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40"
    >
      <div className="flex items-start gap-2.5">
        <div
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={{ background: info.tileBg, color: info.tileColor }}
        >
          <CalendarClock size={17} />
        </div>
        <div className="min-w-0 flex-1">
          {/* 非 hover 完整显示（可换行），hover 操作组出现时截断避让 */}
          <div className="whitespace-normal text-sm font-semibold text-[var(--color-text-primary)] group-hover:truncate group-focus-within:truncate">
            {task.description}
          </div>
          {/* 状态行：彩点 + 着色文本 · 会话模式 */}
          <div className="mt-0.5 flex items-center gap-1.5 text-11">
            <span className="relative flex h-1.5 w-1.5 shrink-0">
              {info.ping && (
                <span
                  className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-75"
                  style={{ background: info.color }}
                />
              )}
              <span
                className="relative inline-flex h-1.5 w-1.5 rounded-full"
                style={{ background: info.color }}
              />
            </span>
            <Tooltip content={info.title ?? ""} disabled={!info.title} side="top">
              <span className="shrink-0 whitespace-nowrap font-semibold" style={{ color: info.color }}>
                {info.label}
              </span>
            </Tooltip>
            <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
            {task.source === "butler" ? (
              <Tooltip
                content="管家自主创建的提醒任务：触发时向管家投递提醒信件，不派生执行会话"
                variant="multiline"
                side="top"
              >
                <span
                  className="shrink-0 whitespace-nowrap rounded-full px-2 font-semibold"
                  style={toneTileStyle("violet")}
                >
                  管家自设
                </span>
              </Tooltip>
            ) : (
              <Tooltip
                content={
                  task.session_mode === "single" && !task.session_id
                    ? "首次触发时自动创建并绑定会话"
                    : task.session_mode === "single"
                      ? `绑定会话：${task.session_id}`
                      : ""
                }
                variant="multiline"
                disabled={task.session_mode !== "single"}
                side="top"
                wrapperClassName="inline-flex min-w-0"
              >
                <span className="min-w-0 truncate whitespace-nowrap text-[var(--color-text-quaternary)]">
                  {task.session_mode === "single" ? "单会话" : "独立会话"}
                </span>
              </Tooltip>
            )}
          </div>
        </div>
        {/* hover / focus 淡入操作组（非 hover 不占位，替代常驻底栏按钮） */}
        <div className="hidden shrink-0 translate-x-0.5 items-center gap-1 transition-all group-hover:translate-x-0 group-hover:flex group-focus-within:translate-x-0 group-focus-within:flex">
          <Tooltip
            content="管家自设任务到点自动提醒，不支持手动执行"
            disabled={task.source !== "butler"}
            side="top"
          >
            <button
              onClick={(e) => {
                e.stopPropagation();
                onRun();
              }}
              disabled={isRunning || task.source === "butler"}
              className="inline-flex h-6 items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:cursor-default disabled:opacity-50"
            >
              <Play size={11} /> {isRunning ? "执行中" : "执行"}
            </button>
          </Tooltip>
          <Tooltip content="编辑" side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onEdit();
              }}
              aria-label="编辑"
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)]"
            >
              <Pencil size={13} />
            </button>
          </Tooltip>
          <Tooltip content={task.enabled ? "暂停" : "启动"} side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onToggle();
              }}
              aria-label={task.enabled ? "暂停" : "启动"}
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)]"
            >
              {task.enabled ? <Pause size={13} /> : <Play size={13} />}
            </button>
          </Tooltip>
          <Tooltip content="删除" side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onDelete();
              }}
              aria-label="删除"
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
            >
              <Trash2 size={13} />
            </button>
          </Tooltip>
        </div>
      </div>
      <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {task.prompt}
      </p>
      {/* 底部 meta：cron · 上次运行 · 下次预计（点分隔） */}
      <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-subtle)] pt-2.5 text-11">
        <Tooltip content={cronTooltip(task.cron)} variant="multiline" side="top" wrapperClassName="inline-flex shrink-0">
          <span className="shrink-0 text-[var(--color-text-quaternary)]">
            {describeCron(task.cron)}
          </span>
        </Tooltip>
        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
        <Tooltip
          content={task.last_run ? `上次运行：${new Date(task.last_run).toLocaleString()}` : "从未执行"}
          variant="multiline"
          side="top"
          wrapperClassName="block min-w-0"
        >
          <span className="block truncate text-[var(--color-text-quaternary)]">
            {task.last_run ? `上次 ${formatShort(task.last_run)}` : "从未执行"}
          </span>
        </Tooltip>
        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
        {task.enabled ? (
          <Tooltip
            content={task.next_run ? `下次预计：${new Date(task.next_run).toLocaleString()}` : ""}
            variant="multiline"
            disabled={!task.next_run}
            side="top"
            wrapperClassName="block min-w-0"
          >
            <span className="block truncate font-medium tabular-nums text-[var(--color-accent)]">
              下次 {formatShort(task.next_run)}
            </span>
          </Tooltip>
        ) : (
          <span className="text-[var(--color-text-quaternary)]">已暂停</span>
        )}
      </div>
    </div>
  );
}
