/**
 * 管家对话流：加载更早消息、装配状态条、空态、消息时间轴、回合终态卡与滚底按钮。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import type { RefObject } from "react";
import type { ButlerStreamEntry } from "../../types/butler";
import { useButlerStore } from "../../store/butlerStore";
import { MessageItem, BUTLER_AVATAR_SRC } from "./ButlerMessageItem";
import { openModelSettings } from "./butlerActions";
import type { ButlerRunFailure } from "./useButlerRunEvents";

/** 时间轴条目：日期/时间分隔线或消息行。 */
export type ButlerTimelineItem =
  | { key: string; type: "divider"; label: string }
  | { key: string; type: "msg"; entry: ButlerStreamEntry; tight: boolean };

export interface ButlerChatStreamProps {
  variant: "page" | "overlay";
  scrollRef: RefObject<HTMLDivElement | null>;
  /** 内容列：useChatScrollFollow 以 callback ref 挂载（ResizeObserver 观测尺寸）。 */
  contentRef: (node: HTMLDivElement | null) => void;
  atBottom: boolean;
  jumpToBottom: () => void;
  conversationHasMore: boolean;
  conversationLoadingMore: boolean;
  onLoadMore: () => void;
  conversationCorrupted: number;
  discovered: boolean;
  butlerSessionId: string | null;
  activationError: string | null;
  conversationLength: number;
  timeline: ButlerTimelineItem[];
  runFailure: ButlerRunFailure | null;
  failureIsStop: boolean;
  failureTitle: string;
  failureBody: string;
  onRetryRun: () => void;
  onCopyFailureDetail: () => void;
  onDismissRunFailure: () => void;
  runNoReply: boolean;
  onDismissRunNoReply: () => void;
  sendError: string | null;
  pendingSend: boolean;
  onRetrySend: () => void;
  submitting: boolean;
  onDismissSendError: () => void;
}

export function ButlerChatStream({
  variant,
  scrollRef,
  contentRef,
  atBottom,
  jumpToBottom,
  conversationHasMore,
  conversationLoadingMore,
  onLoadMore,
  conversationCorrupted,
  discovered,
  butlerSessionId,
  activationError,
  conversationLength,
  timeline,
  runFailure,
  failureIsStop,
  failureTitle,
  failureBody,
  onRetryRun,
  onCopyFailureDetail,
  onDismissRunFailure,
  runNoReply,
  onDismissRunNoReply,
  sendError,
  pendingSend,
  onRetrySend,
  submitting,
  onDismissSendError,
}: ButlerChatStreamProps) {
  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollRef}
        className={`min-h-0 flex-1 overflow-y-auto bg-[var(--color-bg-panel)] ${
          variant === "overlay" ? "px-3 py-1.5" : "px-3.5 py-2"
        }`}
      >
      <div ref={contentRef}>
      {conversationHasMore ? (
        <div className="flex justify-center py-1">
          <button
            type="button"
            className="rounded-full px-2.5 py-0.5 text-11 text-[var(--butler-divider-text)] transition-colors hover:text-[var(--color-text-secondary)] disabled:opacity-50"
            disabled={conversationLoadingMore}
            onClick={onLoadMore}
          >
            {conversationLoadingMore ? "加载中…" : "查看更早的消息"}
          </button>
        </div>
      ) : null}
      {/* 日志损坏提示（UX 评审 P2-4）：历史区顶部一次性呈现，不阻断阅读。 */}
      {conversationCorrupted > 0 ? (
        <div className="flex justify-center py-1">
          <span className="text-11 text-[var(--color-warning)]">
            历史日志中有 {conversationCorrupted} 条记录损坏已跳过
          </span>
        </div>
      ) : null}
      {!discovered ? (
        <div className="mt-8 text-center text-12 text-[var(--butler-divider-text)]">
          正在连接管家…
        </div>
      ) : !butlerSessionId ? (
        /* 未就绪差异化状态条（UX 评审 P0-1）：未配置模型 → 前往设置；
         * 其他装配故障 → 原因 + 重试装配；无失败原因保持轻提示。 */
        activationError ? (
          <div className="mt-8 flex flex-col items-center gap-2 px-6 text-center text-12">
            <div className="font-medium text-[var(--color-warning)]">管家装配失败</div>
            <div className="max-w-[280px] break-words leading-relaxed text-[var(--butler-divider-text)]">
              {activationError}
            </div>
            {activationError.includes("默认模型") || activationError.includes("未配置") ? (
              <button
                type="button"
                className="mt-1 rounded border border-[var(--color-accent)] px-2.5 py-1 text-11 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                onClick={() => void openModelSettings()}
              >
                前往设置配置模型
              </button>
            ) : (
              <button
                type="button"
                className="mt-1 rounded border border-[var(--color-accent)] px-2.5 py-1 text-11 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                onClick={() => void useButlerStore.getState().retryActivation()}
              >
                重试装配
              </button>
            )}
          </div>
        ) : (
          <div className="mt-8 text-center text-12 text-[var(--butler-divider-text)]">
            管家尚未就绪，稍后自动重试
          </div>
        )
      ) : conversationLength === 0 ? (
        /* 空态：微信式会话落地页（头像 + 名称 + 引导语） */
        <div className="flex flex-col items-center gap-2 py-14 text-center">
          <img
            src={BUTLER_AVATAR_SRC}
            alt="管家"
            draggable={false}
            className="size-14 rounded-md object-cover shadow-[var(--butler-bubble-shadow)]"
          />
          <div className="mt-1 text-14 font-medium text-[var(--color-text-primary)]">
            管家
          </div>
          <div className="max-w-[240px] text-12 leading-relaxed text-[var(--color-text-secondary)]">
            把要做的事交给管家，它来派发、跟进并汇总进展。
          </div>
        </div>
      ) : (
        timeline.map((item) =>
          item.type === "divider" ? (
            <div key={item.key} className="butler-chat-divider">
              {item.label}
            </div>
          ) : (
            <MessageItem key={item.key} entry={item.entry} tight={item.tight} />
          ),
        )
      )}
      {/* 回合终态卡（S2）：失败/超步/中断只呈现在 UI，不写入对话日志 */}
      {runFailure ? (
        <div className="butler-msg">
          <div
            className="max-w-[min(100%,560px)] rounded-sm border-l-[3px] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]"
            style={{
              borderColor: failureIsStop
                ? "var(--color-text-tertiary)"
                : "var(--color-danger)",
            }}
          >
            <div className="flex items-center gap-1.5">
              <span
                className="text-11 font-medium"
                style={{
                  color: failureIsStop
                    ? "var(--color-text-secondary)"
                    : "var(--color-danger)",
                }}
              >
                {failureTitle}
              </span>
              {failureIsStop ? null : (
                <button
                  type="button"
                  className="ml-auto text-11 font-medium hover:underline disabled:opacity-50"
                  style={{ color: "var(--color-accent)" }}
                  onClick={onRetryRun}
                  disabled={!butlerSessionId}
                >
                  重试
                </button>
              )}
              {runFailure.detail ? (
                <button
                  type="button"
                  className={`${failureIsStop ? "ml-auto" : ""} text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]`}
                  onClick={onCopyFailureDetail}
                >
                  复制错误
                </button>
              ) : null}
              <button
                type="button"
                className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                onClick={onDismissRunFailure}
              >
                关闭
              </button>
            </div>
            <div className="mt-1 break-words text-12 leading-relaxed text-[var(--butler-bubble-other-text)]">
              {failureBody}
            </div>
          </div>
        </div>
      ) : null}
      {/* 无回复兜底卡（UX 评审 P1-3）：回合正常结束但没有管家发言（事件丢失/
          模型空响应），本地提示 + 重试末轮；仅 UI 呈现，不入对话日志。 */}
      {runNoReply && !runFailure ? (
        <div className="butler-msg">
          <div className="max-w-[min(100%,560px)] rounded-sm border-l-[3px] border-[var(--color-warning)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]">
            <div className="flex items-center gap-1.5">
              <span className="text-11 font-medium" style={{ color: "var(--color-warning)" }}>
                本轮未收到回复
              </span>
              <button
                type="button"
                className="ml-auto text-11 font-medium hover:underline disabled:opacity-50"
                style={{ color: "var(--color-accent)" }}
                onClick={onRetryRun}
                disabled={!butlerSessionId}
              >
                重试
              </button>
              <button
                type="button"
                className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                onClick={onDismissRunNoReply}
              >
                关闭
              </button>
            </div>
            <div className="mt-1 break-words text-12 leading-relaxed text-[var(--butler-bubble-other-text)]">
              管家本轮已结束但没有产生回复，可能未成功调用模型。
            </div>
          </div>
        </div>
      ) : null}
      {/* 本地失败行（S1）：仅 UI 呈现，不写入对话日志，刷新即消失 */}
      {sendError ? (
        <div className="butler-msg">
          <div className="max-w-[min(100%,560px)] rounded-sm border-l-[3px] border-[var(--color-danger)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]">
            <div className="flex items-center gap-1.5">
              <span className="text-11 font-medium" style={{ color: "var(--color-danger)" }}>
                {pendingSend ? "暂未发送" : "发送失败"}
              </span>
              {pendingSend ? null : (
                <button
                  type="button"
                  className="ml-auto text-11 font-medium hover:underline disabled:opacity-50"
                  style={{ color: "var(--color-accent)" }}
                  onClick={onRetrySend}
                  disabled={submitting}
                >
                  重试
                </button>
              )}
              <button
                type="button"
                className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                onClick={onDismissSendError}
              >
                关闭
              </button>
            </div>
            <div className="mt-1 break-words text-12 leading-relaxed text-[var(--butler-bubble-other-text)]">
              {sendError}
            </div>
            <div className="mt-0.5 text-10 text-[var(--color-text-tertiary)]">
              内容已保留在输入区，可修改后重新发送。
            </div>
          </div>
        </div>
      ) : null}
      </div>
      </div>
      {!atBottom ? (
        <button
          type="button"
          onClick={() => jumpToBottom()}
          className="absolute bottom-3 left-1/2 -translate-x-1/2 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-2.5 py-1 text-11 text-[var(--color-text-secondary)] shadow-sm transition-colors hover:text-[var(--color-text-primary)]"
        >
          有新消息 ↓
        </button>
      ) : null}
    </div>
  );
}
