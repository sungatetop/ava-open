/**
 * 管家消息行：用户右侧胶囊 / 管家无气泡正文 / L4 升级卡 / 交付物与媒体卡片。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import { useState } from "react";
import { AlertTriangle } from "lucide-react";
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";
import type { ButlerStreamEntry } from "../../types/butler";
import { Markdown } from "../common/Markdown";
import { ErrorBoundary } from "../common/ErrorBoundary";
import { DeliverableCard } from "./DeliverableCard";
import { FileBubble, ImageBubble, VideoBubble } from "./butlerBubbles";
import { delegateToButler, focusWorkerSession } from "./butlerActions";
import { openInCanvas } from "./butlerConversationShared";
import { ButlerTeamMemberCard } from "./cards/ButlerTeamMemberCard";
import { ButlerTeamSummaryCard } from "./cards/ButlerTeamSummaryCard";

/** 品牌 logo（仅空态欢迎页使用；消息行已去掉头像）。 */
export const BUTLER_AVATAR_SRC = MAIN_AGENT_AVATAR;

/** 长消息折叠阈值：超过任一条件即折叠（行数兜短行密集、字符数兜超长段落）。 */
const FOLD_MAX_CHARS = 600;
const FOLD_MAX_LINES = 14;

/** 是否需要折叠（L4 必达卡与非文本消息不折叠）。 */
function shouldFold(entry: ButlerStreamEntry): boolean {
  if ((entry.kind ?? "text") !== "text") return false;
  if (entry.level === "L4") return false;
  return (
    entry.content.length > FOLD_MAX_CHARS ||
    entry.content.split("\n").length > FOLD_MAX_LINES
  );
}

/**
 * 消息行（去头像）：用户发言为右侧胶囊，管家发言为无气泡正文（Markdown 渲染），
 * 发言方靠对齐方式与底色区分，不再占用头像列。长文本默认折叠到约 14 行，
 * 展开状态只存组件内（不持久化）。
 */
function MessageItemInner({ entry, tight }: { entry: ButlerStreamEntry; tight: boolean }) {
  const [expanded, setExpanded] = useState(false);
  const kind = entry.kind ?? "text";
  const suggestion = entry.suggestion ?? null;
  const sessionId = entry.session_id ?? null;
  const gap = tight ? " butler-msg--tight" : "";

  if (entry.role === "user") {
    // 用户自己发的附件：与管家侧同形态气泡，靠右对齐（对话日志中附件独立成条）。
    if (kind === "file") {
      return (
        <div className={`butler-msg butler-msg--self${gap}`}>
          <FileBubble path={entry.content} />
        </div>
      );
    }
    if (kind === "image" || kind === "video") {
      return (
        <div className={`butler-msg butler-msg--self${gap}`}>
          <div className="max-w-[70%] overflow-hidden rounded-sm shadow-[var(--butler-bubble-shadow)]">
            {kind === "image" ? (
              <ImageBubble path={entry.content} />
            ) : (
              <VideoBubble path={entry.content} />
            )}
          </div>
        </div>
      );
    }
    return (
      <div className={`butler-msg butler-msg--self${gap}`}>
        <div className="butler-self-bubble">{entry.content}</div>
      </div>
    );
  }

  const isEscalation = kind === "text" && entry.level === "L4";
  const foldable = shouldFold(entry);

  return (
    <div className={`butler-msg${gap}`}>
      {isEscalation ? (
        /* L4 升级卡：左侧红色重边 + 动作；必达信息不折叠 */
        <div className="max-w-[min(100%,560px)] rounded-sm border-l-[3px] border-[var(--color-danger)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 text-[var(--butler-bubble-other-text)] shadow-[var(--butler-bubble-shadow)]">
          <div className="flex items-center gap-1.5">
            <span
              className="rounded px-1 text-10 font-semibold"
              style={{ color: "var(--color-danger)", border: "1px solid var(--color-danger)" }}
            >
              {entry.level}
            </span>
            <span className="text-11 font-medium" style={{ color: "var(--color-danger)" }}>
              需要你处理
            </span>
            {sessionId ? (
              <button
                type="button"
                className="ml-auto text-11 font-medium"
                style={{ color: "var(--color-danger)" }}
                onClick={() => void focusWorkerSession(sessionId)}
              >
                转到会话 →
              </button>
            ) : null}
          </div>
          <div className="mt-1 break-words text-13 leading-relaxed">
            <Markdown content={entry.content} />
          </div>
          {suggestion ? (
            <button
              type="button"
              className="mt-1.5 rounded border border-[var(--color-accent)] px-1.5 py-0.5 text-10 text-[var(--color-accent)] hover:bg-[var(--color-bg-hover)]"
              onClick={() => void delegateToButler({ butlerSessionId: entry.butlerSessionId, suggestion })}
            >
              转委派：{suggestion.length > 24 ? `${suggestion.slice(0, 24)}…` : suggestion}
            </button>
          ) : null}
        </div>
      ) : kind === "text" ? (
        /* 管家正文：白底气泡（无尖角），长文本在气泡内折叠 */
        <div className="butler-msg-bubble">
          <div className={`butler-fold${foldable && !expanded ? " is-collapsed" : ""}`}>
            <div className="butler-fold-body">
              <Markdown content={entry.content} className="butler-prose" />
            </div>
            {foldable ? (
              <button
                type="button"
                className="butler-fold-toggle"
                onClick={() => setExpanded((v) => !v)}
              >
                {expanded ? "收起" : `展开全文（${entry.content.length} 字）`}
              </button>
            ) : null}
          </div>
        </div>
      ) : kind === "team_member_card" ? (
        /* 组队成员卡：成员配置展示与编辑/移除（阶段 B，ADR-013 D1） */
        <ButlerTeamMemberCard entry={entry} />
      ) : kind === "team_card" ? (
        /* 组队团队卡：配置总览 + 确认建队/取消 + 打开团队 */
        <ButlerTeamSummaryCard entry={entry} />
      ) : kind === "file" ? (
        /* 交付物：预览式卡片，点击在 Canvas 工作台打开完整产物 */
        <DeliverableCard path={entry.content} />
      ) : (
        /* 图片/视频：媒体本身即消息体，无气泡底色；管家发来的图片点击进工作台 */
        <div className="max-w-[70%] overflow-hidden rounded-sm shadow-[var(--butler-bubble-shadow)]">
          {kind === "image" ? (
            <ImageBubble path={entry.content} onOpen={() => openInCanvas(entry.content)} />
          ) : (
            <VideoBubble path={entry.content} />
          )}
        </div>
      )}
    </div>
  );
}

/**
 * 管家消息级渲染兜底：附件/媒体/交付物卡片（FileBubble/ImageBubble/VideoBubble/
 * DeliverableCard）等非 markdown 路径的渲染异常只降级为本条消息内的错误卡片，
 * 不炸掉整个对话列表（markdown 本身已由 Markdown 内部兜底）。
 */
export function MessageItem({ entry, tight }: { entry: ButlerStreamEntry; tight: boolean }) {
  return (
    <ErrorBoundary
      fallback={() => (
        <div className="butler-msg">
          <div className="flex items-center gap-2 rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
            <AlertTriangle size={13} className="shrink-0 text-[var(--color-warning)]" />
            <span>该消息渲染失败，其余消息不受影响</span>
          </div>
        </div>
      )}
    >
      <MessageItemInner entry={entry} tight={tight} />
    </ErrorBoundary>
  );
}
