import { useEffect, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronUp,
  ListEnd,
  Pencil,
  Send,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { FileChip } from "../common/FileChip";
import { Tooltip } from "../common/Tooltip";
import type { Message } from "../../types/chat";

/** 预览截断长度（对齐 dsh QUEUE_PREVIEW_CHARS；行内再以单行 ellipsis 收尾）。 */
const QUEUE_PREVIEW_CHARS = 200;

interface QueueDockProps {
  /** 待处理消息（steerState === "queued"，含 steer 插话 / queue 排队双通道）。 */
  items: Message[];
  /** 编辑一条待处理消息文本（msgId / itemId / 新文本）。 */
  onEdit: (msgId: string, itemId: string, text: string) => void;
  /** 删除（撤回）一条待处理消息。 */
  onDelete: (msgId: string, itemId: string) => void;
  /** 插话发送一条排队消息（queue → steer 通道，下一轮前注入）。 */
  onPromote: (msgId: string, itemId: string) => void;
  /** 会话是否运行中（插话发送仅运行中可用，对齐 dsh queue.steer）。 */
  running?: boolean;
}

/** dsh 风格操作钮：28px 圆形透明底，图标三级灰，hover 加深，disabled 半透明。 */
function ActionButton({
  title,
  disabled,
  onClick,
  children,
}: {
  title: string;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <Tooltip content={title} side="top">
      <button
        type="button"
        aria-label={title}
        disabled={disabled}
        onClick={onClick}
        className="grid h-7 w-7 shrink-0 place-items-center rounded-full text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)] disabled:cursor-default disabled:opacity-45"
      >
        {children}
      </button>
    </Tooltip>
  );
}

/**
 * 排队消息条（QueueDock，对齐 dsh QueueDock 单行条设计）：渲染在输入区上方，
 * 每条一行——行首通道图标（插话 Zap / 排队 ListEnd）+ 单行截断预览 + 常显操作钮
 * （编辑 / 删除 / 插话发送）。多条时显示「N 条排队消息」计数头并默认折叠
 * （编辑时自动展开），列表限高滚动。空队列不渲染。
 */
export function QueueDock({ items, onEdit, onDelete, onPromote, running = false }: QueueDockProps) {
  const [collapsed, setCollapsed] = useState(true);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");

  const rowCount = items.length;
  // 编辑态自动展开（对齐 dsh interactionActive）。
  const expanded = !collapsed || editingId !== null;
  const listVisible = rowCount === 1 || expanded;

  useEffect(() => {
    // 编辑目标被消费/删除后收起编辑态，避免残留悬挂输入框。
    if (editingId !== null && !items.some((m) => m.id === editingId)) {
      setEditingId(null);
    }
  }, [items, editingId]);

  if (rowCount === 0) return null;

  return (
    <div className="shrink-0 px-5 pb-1 lg:px-8 theme-transition">
      <div className="mx-auto w-full max-w-[800px] overflow-hidden rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] theme-transition">
        {/* 计数头（仅多条）：「N 条排队消息」+ 折叠开关（对齐 dsh queue.count）。 */}
        {rowCount > 1 && (
          <button
            type="button"
            aria-expanded={expanded}
            onClick={() => setCollapsed((c) => !c)}
            className="flex h-9 w-full items-center gap-2.5 px-3 text-13 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <ListEnd size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
            <span className="min-w-0 flex-1 truncate text-left">{rowCount} 条排队消息</span>
            <span className="shrink-0 text-[var(--color-text-tertiary)]">
              {expanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
            </span>
          </button>
        )}
        {listVisible && (
          <ul className="max-h-[180px] overflow-y-auto">
            {items.map((item, index) => {
              const itemId = item.steerItemId ?? "";
              const isSteer = item.steerChannel === "steer";
              const isEditing = editingId === item.id;
              const preview =
                item.content.length > QUEUE_PREVIEW_CHARS
                  ? `${item.content.slice(0, QUEUE_PREVIEW_CHARS)}…`
                  : item.content;
              const channelTitle = isSteer ? "插话 · 等待注入" : "排队 · 会话结束后自动发送";
              return (
                <li
                  key={item.id}
                  className={`flex min-h-9 items-center gap-2.5 py-1 pl-3 pr-1.5 ${index > 0 ? "border-t border-[var(--color-border-default)]" : ""}`}
                >
                  {isEditing ? (
                    <>
                      <input
                        className="min-w-0 flex-1 bg-transparent text-13 text-[var(--color-text-primary)] outline-none"
                        value={draft}
                        autoFocus
                        aria-label="编辑排队消息"
                        onChange={(e) => setDraft(e.target.value)}
                        onKeyDown={(e) => {
                          // Enter 保存；Esc 放弃（与主输入框一致）。
                          if (e.key === "Enter" && !e.shiftKey) {
                            e.preventDefault();
                            const next = draft.trim();
                            if (next) onEdit(item.id, itemId, next);
                            setEditingId(null);
                          } else if (e.key === "Escape") {
                            setEditingId(null);
                          }
                        }}
                      />
                      <div className="flex shrink-0 items-center gap-2.5">
                        <ActionButton
                          title="保存排队消息"
                          disabled={!draft.trim()}
                          onClick={() => {
                            const next = draft.trim();
                            if (next) onEdit(item.id, itemId, next);
                            setEditingId(null);
                          }}
                        >
                          <Check size={14} />
                        </ActionButton>
                        <ActionButton title="取消编辑" onClick={() => setEditingId(null)}>
                          <X size={14} />
                        </ActionButton>
                      </div>
                    </>
                  ) : (
                    <>
                      {/* 行首通道图标：插话 Zap / 排队 ListEnd（ava 双通道语义，单条时兼任 lead）。 */}
                      <Tooltip content={channelTitle} side="top">
                        <span className="shrink-0 text-[var(--color-text-tertiary)]">
                          {isSteer ? <Zap size={14} /> : <ListEnd size={14} />}
                        </span>
                      </Tooltip>
                      {item.attachments && item.attachments.length > 0 && (
                        <span className="flex shrink-0 items-center gap-1 overflow-hidden">
                          {item.attachments.map((a) => (
                            <FileChip key={a.id || a.name} attachment={a} />
                          ))}
                        </span>
                      )}
                      <Tooltip content={preview} variant="multiline" side="top" wrapperClassName="block min-w-0 flex-1">
                        <span className="block w-full truncate text-13 text-[var(--color-text-secondary)]">
                          {preview}
                        </span>
                      </Tooltip>
                      <div className="flex shrink-0 items-center gap-2.5">
                        <ActionButton
                          title="编辑排队消息"
                          onClick={() => {
                            setDraft(item.content);
                            setEditingId(item.id);
                          }}
                        >
                          <Pencil size={14} />
                        </ActionButton>
                        <ActionButton title="删除排队消息" onClick={() => onDelete(item.id, itemId)}>
                          <Trash2 size={14} />
                        </ActionButton>
                        <ActionButton
                          title={running ? "插话发送（中断当前对话并立即发送）" : "立即发送"}
                          onClick={() => onPromote(item.id, itemId)}
                        >
                          <Send size={14} />
                        </ActionButton>
                      </div>
                    </>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}
