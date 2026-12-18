// 同事群聊消息渲染组件族（纯移动自 GroupChatView.tsx，逻辑不变）。
// TypingRow（响应中占位）/ MessageRow（单条消息）/ MessageContent（正文高亮）。

import { FileText } from "lucide-react";
import { Markdown } from "../common/Markdown";
import { FileMessageCard, FILE_MSG_REGEX } from "./FileMessageCard";
import { MENTION_REGEX } from "../../utils/mentionConstants";
import { useGroupStore } from "../../store/groupStore";
import { toneClass, type IconTone } from "../../constants/iconTones";
import type { GroupMessage } from "../../types/group";
import { GROUP_PATH_REGEX, formatTime, senderTone } from "./groupMessageMeta";

/** 响应中占位行：智能体正在生成回复（头像 + 角色名 + 动画点气泡，对齐成员消息版式）。 */
export function TypingRow({ name, tone }: { name: string; tone: IconTone }) {
  return (
    <div className="flex items-start gap-2">
      <div
        className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${toneClass(tone).chip}`}
      >
        {name.slice(0, 1).toUpperCase()}
      </div>
      <div className="flex max-w-[70%] flex-col gap-0.5 items-start">
        <span className="text-11 font-medium text-[var(--color-text-tertiary)]">{name}</span>
        <div className="flex items-center gap-1.5 rounded-2xl rounded-tl-md bg-[var(--color-bg-panel)] px-3.5 py-2.5">
          <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-[var(--color-text-tertiary)]" style={{ animationDelay: "0ms" }} />
          <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-[var(--color-text-tertiary)]" style={{ animationDelay: "150ms" }} />
          <span className="h-1.5 w-1.5 animate-bounce rounded-full bg-[var(--color-text-tertiary)]" style={{ animationDelay: "300ms" }} />
        </div>
      </div>
    </div>
  );
}

/** 单条消息渲染：系统消息居中；自己右侧气泡、他人左侧带头像与昵称；
 *  grouped（接续上一条）时隐藏头像与昵称行、悬停显示时间（主流 IM 分组版式）。 */
export function MessageRow({
  message,
  myId,
  grouped,
  plainMentionRegex,
}: {
  message: GroupMessage;
  myId: string;
  grouped: boolean;
  plainMentionRegex: RegExp | null;
}) {
  if (message.kind === "system" || message.sender_role === "system") {
    return (
      <div className="flex justify-center">
        <span className="rounded-full bg-[var(--color-bg-active)] px-2.5 py-0.5 text-11 text-[var(--color-text-tertiary)]">
          {message.content}
        </span>
      </div>
    );
  }

  // 「我」仅指本实例真人发言（sender_role=user）；本实例智能体的回复（sender_role=auto，
  // sender_id 同为本实例 peer_id）按群成员消息渲染，显示智能体角色名而非「我」。
  const mine = message.sender_id === myId && message.sender_role === "user";
  const initial = (message.sender_name || message.sender_id).slice(0, 1).toUpperCase();
  // 文件分享消息（`[文件] name (size)`，单行）渲染为文件卡：查看预览 + 下载。
  const fileMatch =
    message.kind === "text" && !message.content.includes("\n")
      ? message.content.match(FILE_MSG_REGEX)
      : null;
  // 新链路附件（message.attachments 元数据）：每项一张文件卡（图片内联缩略图）；
  // 兜底正文恰为单行 `[文件]` 时不重复渲染正文（卡片即正文，兼容旧版本对端）。
  const atts = message.attachments ?? [];
  const bubbleClass = `break-words text-sm leading-relaxed ${
    mine
      ? "whitespace-pre-wrap rounded-2xl rounded-br-md bg-[var(--color-accent-subtle)] px-3.5 py-2 text-[var(--color-text-primary)]"
      : "rounded-2xl rounded-tl-md bg-[var(--color-bg-panel)] px-3.5 py-2 text-[var(--color-text-primary)]"
  }`;

  return (
    <div className={`group flex items-start gap-2 ${mine ? "flex-row-reverse" : ""}`}>
      {grouped ? (
        /* 接续消息：头像占位保持缩进对齐（Slack/Telegram 式分组） */
        <div className="w-8 shrink-0" />
      ) : (
        <div
          className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${
            mine
              ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
              : toneClass(senderTone(message.sender_id)).chip
          }`}
        >
          {initial}
        </div>
      )}
      <div className={`flex min-w-0 max-w-[70%] flex-col gap-0.5 ${mine ? "items-end" : "items-start"}`}>
        {!grouped && (
          <div className="flex items-baseline gap-1.5">
            <span className="text-11 font-medium text-[var(--color-text-tertiary)]">
              {mine ? "我" : message.sender_name || message.sender_id}
            </span>
            <span className="text-10 text-[var(--color-text-quaternary)] tabular-nums">
              {formatTime(message.timestamp)}
            </span>
          </div>
        )}
        <div className="flex items-center gap-1.5">
          {mine && grouped && (
            <span className="shrink-0 self-center text-10 tabular-nums text-[var(--color-text-quaternary)] opacity-0 transition-opacity group-hover:opacity-100">
              {formatTime(message.timestamp)}
            </span>
          )}
          {atts.length > 0 ? (
            <div className={`flex flex-col gap-1.5 ${mine ? "items-end" : "items-start"}`}>
              {!fileMatch && (
                <div className={bubbleClass}>
                  <MessageContent content={message.content} mine={mine} plainMentionRegex={plainMentionRegex} />
                </div>
              )}
              {atts.map((a) => (
                <FileMessageCard key={a.path} groupId={message.group_id} name={a.name} mine={mine} />
              ))}
            </div>
          ) : fileMatch ? (
            <FileMessageCard groupId={message.group_id} name={fileMatch[1]} mine={mine} />
          ) : (
            <div className={bubbleClass}>
              <MessageContent content={message.content} mine={mine} plainMentionRegex={plainMentionRegex} />
            </div>
          )}
          {!mine && grouped && (
            <span className="shrink-0 self-center text-10 tabular-nums text-[var(--color-text-quaternary)] opacity-0 transition-opacity group-hover:opacity-100">
              {formatTime(message.timestamp)}
            </span>
          )}
        </div>
      </div>
    </div>
  );
}

/** 消息正文渲染：@Name(agent_id=…) token 与裸 @成员名（智能体回复/REST 直发场景）统一高亮为
 *  mention pill（accent 底色，对齐主界面语义）；群文件裸路径渲染为可下载文件 chip；
 *  其余文本段：自己的消息维持纯文本，他人消息走 Markdown 渲染。 */
function MessageContent({
  content,
  mine,
  plainMentionRegex,
}: {
  content: string;
  mine: boolean;
  plainMentionRegex: RegExp | null;
}) {
  const matches: { idx: number; len: number; display: string; path?: string }[] = [];
  for (const m of content.matchAll(MENTION_REGEX)) {
    matches.push({ idx: m.index ?? 0, len: m[0].length, display: `@${m[1].trim()}` });
  }
  if (plainMentionRegex) {
    for (const m of content.matchAll(plainMentionRegex)) {
      matches.push({ idx: m.index ?? 0, len: m[0].length, display: `@${m[1]}` });
    }
  }
  for (const m of content.matchAll(GROUP_PATH_REGEX)) {
    const path = m[0];
    matches.push({ idx: m.index ?? 0, len: path.length, display: path.split("/").pop() || path, path });
  }
  matches.sort((a, b) => a.idx - b.idx);
  const parts: React.ReactNode[] = [];
  let last = 0;
  let key = 0;
  for (const hit of matches) {
    if (hit.idx < last) continue; // token 与裸名重叠时 token 优先
    if (hit.idx > last) parts.push(<TextSegment key={`text-${key++}`} content={content.slice(last, hit.idx)} mine={mine} />);
    parts.push(
      hit.path ? (
        <span
          key={`file-${key++}`}
          role="button"
          aria-label={`下载文件 ${hit.display}`}
          tabIndex={0}
          onClick={() => {
            const gid = hit.path!.split("/")[1];
            void useGroupStore.getState().downloadFile(gid, hit.path!, hit.display);
          }}
          className="mx-0.5 inline-flex max-w-full cursor-pointer items-center gap-1 rounded-[4px] bg-[var(--color-bg-active)] px-1 py-px align-baseline font-medium text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
        >
          <FileText size={12} className="shrink-0" />
          <span className="truncate">{hit.display}</span>
        </span>
      ) : (
        <span
          key={`mention-${key++}`}
          className="mx-0.5 rounded-[4px] bg-[var(--color-accent-subtle)] px-1 py-px font-medium text-[var(--color-accent)]"
        >
          {hit.display}
        </span>
      ),
    );
    last = hit.idx + hit.len;
  }
  if (last < content.length) parts.push(<TextSegment key={`text-${key++}`} content={content.slice(last)} mine={mine} />);
  return <>{parts}</>;
}

/** 文本段：自己的消息纯文本（气泡容器已含 pre-wrap），其余经 Markdown 组件渲染。 */
function TextSegment({ content, mine }: { content: string; mine: boolean }) {
  if (mine) return <>{content}</>;
  return <Markdown content={content} />;
}
