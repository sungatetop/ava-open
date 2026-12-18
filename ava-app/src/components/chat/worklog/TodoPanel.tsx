import { useMemo, useState } from "react";
import { CheckCircle2, Circle, ListChecks, Loader2, ChevronRight } from "lucide-react";
import type { TodoItem } from "../../../types/chat";
import { TODO_STATUS_LABELS } from "./util";

/** 可折叠 TodoWrite 清单。
 *  默认展开任务详情，可点击摘要行收起；去卡片化——无边框底色，
 *  融入时间轴缩进，仅用颜色表达状态（不用删除线、不用卡片）。 */
export function TodoPanel({ todos }: { todos: TodoItem[] }) {
  // 默认展开：清单详情始终可见，可点击摘要行收起。
  const [open, setOpen] = useState(true);

  const stats = useMemo(() => {
    const completed = todos.filter((t) => t.status === "completed").length;
    const running = todos.filter((t) => t.status === "in_progress");
    return {
      completed,
      running,
      percent: todos.length ? Math.round((completed / todos.length) * 100) : 0,
      total: todos.length,
    };
  }, [todos]);

  if (todos.length === 0) {
    // todo 为空时保留摘要行占位（工作面板依赖它维持高度，避免下方 Tab 栏跳动）。
    return (
      <div className="py-0.5">
        <div className="flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left">
          <ListChecks size={14} className="shrink-0 text-[var(--color-text-quaternary)]" />
          <span className="text-[length:var(--wl-step-size)] text-[var(--color-text-secondary)]">任务清单</span>
          <span className="min-w-0 flex-1 text-[length:var(--wl-step-size)] text-[var(--color-text-tertiary)]">
            暂无任务
          </span>
        </div>
      </div>
    );
  }

  const statusIcon = (t: TodoItem) => {
    switch (t.status) {
      case "completed":
        return <CheckCircle2 size={14} className="text-[var(--color-success)]" />;
      case "in_progress":
        return <Loader2 size={14} className="animate-spin text-[var(--color-accent)]" />;
      default:
        return <Circle size={14} className="text-[var(--color-text-quaternary)]" />;
    }
  };

  const statusClass = (t: TodoItem) =>
    t.status === "completed"
      ? "text-[var(--color-success)]"
      : t.status === "in_progress"
        ? "text-[var(--color-accent-hover)]"
        : "text-[var(--color-text-tertiary)]";

  return (
    <div className="py-0.5">
      {/* 摘要行：标题 + 进度 + 内联迷你进度条，样式与 StepRow 行对齐 */}
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <ListChecks size={14} className="shrink-0 text-[var(--color-accent)]" />
        <span className="text-[length:var(--wl-step-size)] text-[var(--color-text-secondary)]">任务清单</span>
        {/* 运行中显示当前任务短语，否则显示 N/M · 百分比 */}
        {stats.running.length > 0 ? (
          <span className="min-w-0 flex-1 truncate text-[length:var(--wl-step-size)] text-[var(--color-text-tertiary)]">
            {stats.running[0].activeForm || stats.running[0].content}
          </span>
        ) : (
          <span className="min-w-0 flex-1 text-[length:var(--wl-step-size)] text-[var(--color-text-tertiary)]">
            {stats.completed}/{stats.total} · {stats.percent}%
          </span>
        )}
        <span className="h-1 w-16 shrink-0 overflow-hidden rounded-full bg-[var(--color-bg-hover)]">
          <span
            className="block h-full rounded-full bg-[var(--color-accent)] transition-[width] duration-[var(--duration-slow)]"
            style={{ width: `${stats.percent}%` }}
          />
        </span>
        <ChevronRight
          size={14}
          className={`shrink-0 text-[var(--color-text-tertiary)] transition-transform ${open ? "rotate-90" : ""}`}
        />
      </button>

      {/* 展开详情：缩进任务列表（悬挂在时间轴引导线内） */}
      {open && (
        <div className="mt-1 space-y-1 px-2">
          {todos.map((t, i) => (
            <div key={t.content} className="flex items-start gap-2 py-0.5">
              <span className="mt-0.5 shrink-0">{statusIcon(t)}</span>
              <div className="min-w-0 flex-1">
                <div className="flex items-start justify-between gap-2">
                  <span className="min-w-0 flex-1 text-[length:var(--wl-sub-size)] leading-snug text-[var(--color-text-primary)]">
                    <span className="mr-1 text-[length:var(--wl-meta-size)] font-semibold text-[var(--color-text-tertiary)]">
                      {String(i + 1).padStart(2, "0")}
                    </span>
                    {t.content}
                  </span>
                  <span className={`shrink-0 text-[length:var(--wl-meta-size)] font-semibold ${statusClass(t)}`}>
                    {TODO_STATUS_LABELS[t.status]}
                  </span>
                </div>
                {t.activeForm && t.status === "in_progress" && (
                  <div className="mt-0.5 truncate text-[length:var(--wl-meta-size)] text-[var(--color-accent-hover)]">
                    {t.activeForm}
                  </div>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
