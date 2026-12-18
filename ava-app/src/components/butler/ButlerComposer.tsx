/**
 * 管家对话输入区：附件 chip、插话排队、活动条、离线细条、发送/停止按钮。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import type { DragEvent as ReactDragEvent } from "react";
import { Loader2, Paperclip, Square, AlertTriangle } from "lucide-react";
import type { Attachment } from "../../types/chat";
import { FileChip } from "../common/FileChip";
import { Tooltip } from "../common/Tooltip";
import type { ButlerActivity } from "./useButlerRunEvents";

export interface ButlerComposerProps {
  variant: "page" | "overlay";
  dragOver: boolean;
  onDragOver: (e: ReactDragEvent) => void;
  onDragLeave: (e: ReactDragEvent) => void;
  onDrop: (e: ReactDragEvent) => void;
  queued: Array<{ id: string; text: string }>;
  onCancelQueued: (id: string) => void;
  activity: ButlerActivity | null;
  activityElapsed: string;
  connected: boolean;
  pendingSend: boolean;
  uploadError: string | null;
  onDismissUploadError: () => void;
  attachments: Attachment[];
  onRemoveAttachment: (id: string) => void;
  butlerSessionId: string | null;
  uploading: boolean;
  onPickAttachments: () => void;
  draft: string;
  onDraftChange: (v: string) => void;
  onSend: () => void;
  isRunning: boolean;
  stopping: boolean;
  onStopRun: () => void;
  submitting: boolean;
  canSend: boolean;
}

export function ButlerComposer({
  variant,
  dragOver,
  onDragOver,
  onDragLeave,
  onDrop,
  queued,
  onCancelQueued,
  activity,
  activityElapsed,
  connected,
  pendingSend,
  uploadError,
  onDismissUploadError,
  attachments,
  onRemoveAttachment,
  butlerSessionId,
  uploading,
  onPickAttachments,
  draft,
  onDraftChange,
  onSend,
  isRunning,
  stopping,
  onStopRun,
  submitting,
  canSend,
}: ButlerComposerProps) {
  return (
    <div
      className={`relative shrink-0 border-t border-[var(--color-border-default)] bg-[var(--color-bg-panel)] ${
        variant === "overlay" ? "px-2 pb-1 pt-1.5" : "px-2.5 pb-1.5 pt-2"
      }`}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      {dragOver ? (
        <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-xs bg-[var(--color-accent-subtle)] text-12 font-medium text-[var(--color-accent)]">
          松开即上传文件
        </div>
      ) : null}
      {/* 待注入插话（S3）：运行中发送即时落入对话流，agent loop 侧排队待下一步注入 */}
      {queued.length > 0 ? (
        <div className="mb-1.5 flex flex-wrap items-center gap-1">
          <span className="text-10 text-[var(--color-text-tertiary)]">
            插话待注入 {queued.length}
          </span>
          {queued.map((q) => (
            <span
              key={q.id}
              className="flex max-w-[220px] items-center gap-0.5 rounded-full bg-[var(--color-bg-hover)] py-0.5 pl-2 pr-0.5 text-10 text-[var(--color-text-secondary)]"
            >
              <Tooltip content={q.text} variant="multiline" wrapperClassName="inline-flex min-w-0">
                <span className="truncate">{q.text || "（附件）"}</span>
              </Tooltip>
              <Tooltip content="撤回" side="top">
                <button
                  type="button"
                  aria-label="撤回插话"
                  className="shrink-0 rounded-full px-1 text-[var(--color-text-tertiary)] hover:text-[var(--color-danger)]"
                  onClick={() => onCancelQueued(q.id)}
                >
                  ×
                </button>
              </Tooltip>
            </span>
          ))}
        </div>
      ) : null}
      {/* 活动条（S2）：只显示阶段、步数与耗时，不显示工具参数与结果 */}
      {activity ? (
        <div className="mb-1.5 flex items-center gap-1.5 px-0.5 text-10 text-[var(--color-text-secondary)]">
          <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-[var(--color-accent)]" />
          <span className="min-w-0 flex-1 truncate">{activity.label}</span>
          <span className="shrink-0 tabular-nums text-[var(--color-text-tertiary)]">
            {activity.steps > 0 ? `已执行 ${activity.steps} 步 · ` : ""}
            {activityElapsed}
          </span>
        </div>
      ) : null}
      {/* 离线细条（S1）：断连时明确区分「离线」与「管家在忙」；有积压时一并提示 */}
      {!connected ? (
        <div className="mb-1.5 flex items-center gap-1.5 rounded-xs bg-[var(--color-bg-hover)] px-2 py-1 text-10 text-[var(--color-warning)]">
          <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-current" />
          <span>
            连接已中断，正在重连…{pendingSend ? "（1 条消息待发送，恢复后自动补发）" : ""}
          </span>
        </div>
      ) : null}
      {/* 附件失败提示（UX 评审 P1-6）：选文件/上传失败在输入区上方可感知 */}
      {uploadError ? (
        <div className="mb-1.5 flex items-center gap-1.5 rounded-xs bg-[var(--color-bg-hover)] px-2 py-1 text-11">
          <AlertTriangle size={12} className="shrink-0 text-[var(--color-danger)]" />
          <span className="min-w-0 flex-1 break-words text-[var(--color-danger)]">
            附件上传失败：{uploadError}
          </span>
          <button
            type="button"
            className="shrink-0 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            onClick={onDismissUploadError}
          >
            关闭
          </button>
        </div>
      ) : null}
      {attachments.length > 0 ? (
        <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
          {attachments.map((a) => (
            <FileChip
              key={a.id}
              attachment={a}
              onRemove={() => onRemoveAttachment(a.id)}
            />
          ))}
        </div>
      ) : null}
      <div className="flex items-end gap-2">
        <Tooltip content="添加文件（也可直接拖入）" side="top">
          <button
            type="button"
            aria-label="添加文件"
            className="flex size-8 shrink-0 items-center justify-center rounded-xs text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-40"
            onClick={onPickAttachments}
            disabled={!butlerSessionId || uploading}
          >
            {uploading ? <Loader2 size={15} className="animate-spin" /> : <Paperclip size={15} />}
          </button>
        </Tooltip>
        <div className="min-w-0 flex-1 rounded-sm bg-[var(--color-bg-input)] px-2.5 py-1.5">
          <textarea
            className="max-h-24 min-h-[20px] w-full resize-none bg-transparent text-13 leading-5 outline-none placeholder:text-[var(--color-text-tertiary)] disabled:opacity-60"
            placeholder="向管家交办任务…"
            rows={1}
            value={draft}
            onChange={(e) => onDraftChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                onSend();
              }
            }}
            disabled={!butlerSessionId}
          />
        </div>
        {/* 停止（S2）：仅在运行中显示；点击后等 run_end(interrupted) 收尾 */}
        {isRunning ? (
          <Tooltip content={stopping ? "正在停止…" : "停止本轮"} side="top">
            <button
              type="button"
              aria-label={stopping ? "正在停止" : "停止本轮"}
              className="flex size-8 shrink-0 items-center justify-center rounded-xs text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-danger)] disabled:cursor-not-allowed disabled:opacity-50"
              onClick={onStopRun}
              disabled={stopping}
            >
              {stopping ? (
                <Loader2 size={14} className="animate-spin" />
              ) : (
                <Square size={12} className="fill-current" />
              )}
            </button>
          </Tooltip>
        ) : null}
        <Tooltip
          content={
            submitting
              ? "发送中…"
              : isRunning
                ? "本轮进行中，将作为插话在下一步注入（Enter）"
                : "发送（Enter）"
          }
          variant="multiline"
          side="top"
        >
          <button
            type="button"
            aria-label={submitting ? "发送中" : isRunning ? "发送插话" : "发送"}
            className="flex h-8 shrink-0 items-center justify-center gap-1 rounded-xs px-3 text-12 font-medium transition-opacity hover:opacity-90 disabled:cursor-not-allowed"
            style={{
              background: canSend ? "var(--butler-send-btn-bg)" : "var(--color-bg-active)",
              color: canSend ? "var(--color-text-inverse)" : "var(--color-text-tertiary)",
            }}
            onClick={onSend}
            disabled={!canSend}
          >
            {submitting ? (
              <span className="size-3 animate-spin rounded-full border-[1.5px] border-current border-t-transparent" />
            ) : null}
            {submitting ? "发送中" : isRunning ? "插话" : "发送"}
          </button>
        </Tooltip>
      </div>
      <div className="mt-1 flex items-center justify-between px-0.5 text-10 text-[var(--color-text-tertiary)]">
        <span>
          Enter 发送 · Shift+Enter 换行 · 可拖入文件
          {uploading ? " · 上传中…" : ""}
        </span>
        {isRunning ? <span>运行中 · Enter 发送插话</span> : null}
      </div>
    </div>
  );
}
