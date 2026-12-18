import React from "react";
import { motion } from "framer-motion";
import { SPRING_DRAG } from "../../../constants/motion";
import { MessageSquare, Clock, Bot, Check, X, Loader2, Edit2, Archive } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import type { Session } from "../../../store/chatStore";
import { formatRelativeTime, formatShortTime } from "./sidebarShared";

/** 会话行：普通会话平铺展示，任务运行行（taskRun）无图标与重命名入口，主标签展示运行时间。 */
export function SessionItem({
  session,
  active,
  tabStop,
  running,
  editing,
  editTitle,
  taskRun = false,
  onEditTitleChange,
  onStartEdit,
  onSaveEdit,
  onCancelEdit,
  onDelete,
  onOpen,
  onTabStopChange,
}: {
  session: Session;
  active: boolean;
  /** roving tabindex：整张列表只有一个会话项获得 tab 停靠点。 */
  tabStop: boolean;
  running: boolean;
  editing: boolean;
  editTitle: string;
  taskRun?: boolean;
  onEditTitleChange: (v: string) => void;
  onStartEdit: (e: React.MouseEvent, id: string, title: string) => void;
  onSaveEdit: (e: React.MouseEvent, id: string) => void;
  onCancelEdit: (e: React.MouseEvent) => void;
  onDelete: (e: React.MouseEvent, id: string) => void;
  onOpen: (id: string) => void;
  onTabStopChange: (id: string) => void;
}) {
  // 任务运行行：组内各次运行标题相同，主标签用相对时间区分。
  const label = taskRun
    ? formatRelativeTime(session.updated_at) || "运行记录"
    : session.title || "新对话";
  // 右侧信息簇时间：今日 HH:mm / 昨天 HH:mm / 7 日内 周X / 更早 M月D日（评审 §6.3.2）。
  const metaTime = formatShortTime(session.updated_at);

  // 键盘导航：Enter/Space 打开会话，F2 重命名，Delete 删除，↑↓/Home/End 移动 roving 焦点。
  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (editing) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onOpen(session.id);
      return;
    }
    if (e.key === "F2" && !taskRun) {
      e.preventDefault();
      onStartEdit(e as unknown as React.MouseEvent, session.id, session.title);
      return;
    }
    if ((e.key === "Delete" || e.key === "Backspace") && !taskRun) {
      e.preventDefault();
      onDelete(e as unknown as React.MouseEvent, session.id);
      return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
    const list = e.currentTarget.closest('[role="listbox"]');
    if (!list) return;
    const options = Array.from(list.querySelectorAll<HTMLElement>('[role="option"]'));
    const index = options.indexOf(e.currentTarget);
    if (index < 0) return;
    const nextIndex =
      e.key === "Home"
        ? 0
        : e.key === "End"
          ? options.length - 1
          : Math.min(options.length - 1, Math.max(0, index + (e.key === "ArrowDown" ? 1 : -1)));
    const target = options[nextIndex];
    if (!target) return;
    e.preventDefault();
    target.focus();
    const targetId = target.dataset.sessionId;
    if (targetId) onTabStopChange(targetId);
  };

  return (
    <div
      role="option"
      aria-selected={active}
      aria-label={`${label}${metaTime ? `，${metaTime}` : ""}`}
      tabIndex={editing ? -1 : tabStop ? 0 : -1}
      data-session-id={session.id}
      onClick={() => onOpen(session.id)}
      onKeyDown={handleKeyDown}
      onFocus={() => onTabStopChange(session.id)}
      className={`
        group relative flex h-[var(--sidebar-row-h)] items-center gap-2 rounded-[var(--sidebar-row-radius)] px-2 cursor-pointer text-sm transition-colors duration-[var(--duration-normal)] outline-none focus-visible:shadow-[var(--focus-ring)]
        ${
          active
            ? "text-[var(--color-accent)] focus-within:bg-[var(--sidebar-hover-bg)]"
            : "text-[var(--sidebar-soft-text)] hover:bg-[var(--sidebar-hover-bg)] hover:text-[var(--sidebar-strong)] focus-within:bg-[var(--sidebar-hover-bg)] touch:bg-[var(--sidebar-hover-bg)]"
        }
      `}
    >
      {/* z1 选中胶囊：layoutId 共享元素，切换会话时平滑滑动至新项（spring 物理）。
          与右侧信息簇分层，避免胶囊滑过时把信息簇一起带走。 */}
      {active && (
        <motion.div
          layoutId="session-active-pill"
          transition={SPRING_DRAG}
          className="absolute inset-0 rounded-[var(--sidebar-row-radius)] bg-[var(--color-accent-muted)] transition-colors group-hover:bg-[var(--sidebar-active-hover-bg)] group-focus-within:bg-[var(--sidebar-active-hover-bg)] touch:bg-[var(--sidebar-active-hover-bg)]"
          aria-hidden="true"
        />
      )}
      {active && (
        <span
          className="absolute left-0 top-1/2 h-3.5 w-0.5 -translate-y-1/2 rounded-full bg-[var(--color-accent)]"
          aria-hidden="true"
        />
      )}
      {!taskRun && (
        <div className={`relative z-10 shrink-0 flex items-center justify-center ${active ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)] opacity-80 group-hover:opacity-100"}`}>
          {session.session_type === "task" ? (
            <Clock size={14} />
          ) : session.session_type === "a2a" ? (
            <Bot size={14} />
          ) : session.session_type === "wechat" ? (
            <img src="/channel-logos/weixin.svg" className="h-3.5 w-3.5 object-contain" alt="微信" />
          ) : session.session_type === "feishu" ? (
            <img src="/channel-logos/lark.svg" className="h-3.5 w-3.5 object-contain" alt="飞书" />
          ) : session.session_type === "dingtalk" ? (
            <img src="/channel-logos/dingtalk.svg" className="h-3.5 w-3.5 object-contain" alt="钉钉" />
          ) : (
            <MessageSquare size={14} />
          )}
        </div>
      )}

      {editing ? (
        <div className="relative flex min-w-0 flex-1 items-center gap-1" onClick={(e) => e.stopPropagation()}>
          <input
            type="text"
            value={editTitle}
            onChange={(e) => onEditTitleChange(e.target.value)}
            className="flex-1 min-w-0 bg-[var(--color-bg-input)] border border-[var(--sidebar-line)] rounded-lg px-2.5 py-1.5 text-xs focus:outline-none focus:border-[var(--color-border-focus)] text-[var(--sidebar-strong)] transition-colors"
            autoFocus
            onKeyDown={(e) => {
              if (e.key === "Enter") onSaveEdit(e as unknown as React.MouseEvent, session.id);
              if (e.key === "Escape") onCancelEdit(e as unknown as React.MouseEvent);
            }}
          />
          <Tooltip content="保存标题" side="top">
            <button onClick={(e) => onSaveEdit(e, session.id)} aria-label="保存标题" className="p-1.5 text-[var(--color-success)] hover:text-[var(--color-success)] rounded-lg hover:bg-[var(--sidebar-hover-bg)]">
              <Check size={12} />
            </button>
          </Tooltip>
          <Tooltip content="取消编辑" side="top">
            <button onClick={onCancelEdit} aria-label="取消编辑" className="p-1.5 text-[var(--sidebar-soft-text)] hover:text-[var(--color-error)] rounded-lg hover:bg-[var(--sidebar-hover-bg)]">
              <X size={12} />
            </button>
          </Tooltip>
        </div>
      ) : (
        <>
          {/* z2 正文层：恒定内边距，hover 不改变标题可用宽度（零重排） */}
          <div className="relative z-10 flex min-w-0 flex-1 items-center gap-2 pl-1 pr-2">
            {/* 标题全量文案走统一 Tooltip（multiline 3 行上限），原生 title 已移除避免双提示 */}
            <Tooltip
              content={
                <>
                  {label}
                  {metaTime && <span className="mt-0.5 block opacity-70">{metaTime}</span>}
                </>
              }
              variant="multiline"
              wrapperClassName="block min-w-0 flex-1"
            >
              <span className={`block w-full truncate text-13 leading-4 ${active ? "font-medium text-[var(--color-accent)]" : "font-normal text-[var(--sidebar-strong)]"}`}>
                {label}
              </span>
            </Tooltip>
            {running && (
              <Loader2 size={12} className={`animate-spin shrink-0 ${active ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)]"}`} />
            )}
          </div>

          {/* z3 右侧信息簇：绝对定位覆盖层，不参与文档流 → hover 前后零重排。
              默认收起；hover / 键盘 focus-within / 触屏（hover:none）常显。
              进场 opacity+4px 位移 140ms，退场 90ms（评审 §6.3.5，不做缩放）。 */}
          <div
            className={`pointer-events-none absolute inset-y-0 right-0 z-20 flex translate-x-1 items-center gap-1 pr-2 pl-4 opacity-0 transition-[opacity,transform] duration-[90ms] ease-[var(--ease-out)] group-hover:pointer-events-auto group-hover:translate-x-0 group-hover:opacity-100 group-hover:duration-[140ms] group-focus-within:pointer-events-auto group-focus-within:translate-x-0 group-focus-within:opacity-100 group-focus-within:duration-[140ms] touch:pointer-events-auto touch:translate-x-0 touch:opacity-100 bg-[var(--sidebar-hover-bg)] [mask-image:linear-gradient(to_right,transparent,black_var(--sidebar-meta-fade))] [-webkit-mask-image:linear-gradient(to_right,transparent,black_var(--sidebar-meta-fade))]`}
          >
            {/* 选中行：在 hover 底上叠一层 accent-muted（与选中胶囊同色系），保证覆盖层不透明 */}
            {active && <span aria-hidden="true" className="absolute inset-0 bg-[var(--color-accent-muted)]" />}
            {/* 覆盖层用左侧 16px 的 mask 渐隐：标题尾部渐隐进底色，而不是被硬切断 */}
            <span className="relative shrink-0 text-11 tabular-nums text-[var(--sidebar-soft-text)]">{metaTime}</span>
            {!taskRun && (
              <Tooltip content="重命名" side="top">
                <button
                  onClick={(e) => onStartEdit(e, session.id, session.title)}
                  className="relative grid h-6 w-6 shrink-0 place-items-center rounded-sm text-[var(--sidebar-soft-text)] transition-colors hover:bg-[var(--sidebar-hover-bg)] hover:text-[var(--sidebar-strong)]"
                  aria-label={`重命名 ${label}`}
                >
                  <Edit2 size={13} />
                </button>
              </Tooltip>
            )}
            <Tooltip content="归档" side="top">
              <button
                onClick={(e) => onDelete(e, session.id)}
                className="relative grid h-6 w-6 shrink-0 place-items-center rounded-sm text-[var(--sidebar-soft-text)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--sidebar-strong)]"
                aria-label={`归档 ${label}`}
              >
                <Archive size={13} />
              </button>
            </Tooltip>
          </div>
        </>
      )}
    </div>
  );
}
