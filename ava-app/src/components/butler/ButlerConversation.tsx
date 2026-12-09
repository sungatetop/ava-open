/**
 * 管家对话共享组件：悬浮窗面板「对话 tab」与主窗口管家视图复用的同一份
 * 对话界面（表达与执行分离的对话流渲染 + 输入区 + 发送 + 运行态）。
 *
 * 自治职责：butler 会话发现（失败定时重试）→ 对话日志尾部窗口加载 → 全局
 * 事件订阅（butler_conversation 增量按 id 去重、L4 升级 OS 通知带跨窗口去重）
 * → per-session run_end 收尾清忙 → 对话流自动滚底（首装瞬时、增量平滑）。
 * 消费方（悬浮窗 / 主窗口）是不同 Webview 上下文，各自持独立连接与 store，
 * 双方同挂时增量推送按 id 幂等。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";
import type { DragEvent as ReactDragEvent } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { Loader2, Paperclip, Square, AlertTriangle } from "lucide-react";

import { connectEvents } from "../../events";
import { useChatScrollFollow } from "../../hooks/useChatScrollFollow";
import { useButlerStore } from "../../store/butlerStore";
import { useChatStore } from "../../store/chatStore";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { useToastStore } from "../../store/toastStore";
import { useAppViewStore } from "../../store/appViewStore";
import type { Attachment } from "../../types/chat";
import type { ButlerConversationEntry, ButlerStreamEntry } from "../../types/butler";
import { Markdown } from "../common/Markdown";
import { ErrorBoundary } from "../common/ErrorBoundary";
import { FileChip } from "../common/FileChip";
import { Tooltip } from "../common/Tooltip";
import { DeliverableCard } from "./DeliverableCard";
import { butlerApi } from "../../api/butler";
import { apiErrorMessage } from "../../api/client";
import { filesApi } from "../../api/files";
import { sessionsApi } from "../../api/sessions";
import { getAssetUrl } from "../../utils/asset";

/** 信箱级别 → 视觉语义（§5.5 注意力分级）。 */
export const LEVEL_CLASS: Record<string, string> = {
  L2: "var(--color-text-secondary)",
  L3: "var(--color-warning)",
  L4: "var(--color-danger)",
};

/** 从任意路径取文件名（兼容 / 与 \ 分隔及尾部分隔符）。 */
export const fileNameOf = (p: string) => p.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || p;

/** 条目时间解析（兼容毫秒字符串与 ISO 风格；无效返回 null）。 */
export function tsDate(ts: string): Date | null {
  if (!ts) return null;
  const ms = Number(ts);
  const d = Number.isFinite(ms) && ms > 0 ? new Date(ms) : new Date(ts);
  return Number.isNaN(d.getTime()) ? null : d;
}

const pad2 = (n: number) => String(n).padStart(2, "0");

/** 日期分组标题（微信式居中灰字：2026-11-07）。 */
export const formatDay = (d: Date) => `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;

/** 行内时间（HH:MM）。 */
export const formatTime = (d: Date) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;

/** 活动条用时（mm:ss；不足 1 分钟也按 00:xx 展示）。 */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  return `${pad2(Math.floor(total / 60))}:${pad2(total % 60)}`;
}

/** 工具名 → 活动条短语（未知工具回退「处理中」；只表达阶段，不暴露参数）。 */
const TOOL_ACTIVITY_LABEL: Record<string, string> = {
  create_session: "正在派发新会话",
  send_message_to_session: "正在跟进已有会话",
  list_sessions: "正在盘点会话",
  list_workspaces: "正在盘点工作区",
  send_message_to_user: "正在整理回复",
};

const toolActivityLabel = (name: string) => TOOL_ACTIVITY_LABEL[name] ?? "处理中";

/** 条目摘要（聊天记录列表行用；非文本按形态标注，文件展开文件名）。 */
export function entrySummary(e: ButlerConversationEntry): string {
  const kind = e.kind ?? "text";
  if (kind === "image") return "[图片]";
  if (kind === "video") return "[视频]";
  if (kind === "file") return `[文件] ${fileNameOf(e.content)}`;
  return e.content;
}

/** 待上传附件：web/图片携带内容 Blob，Tauri 文档类仅携带本地路径（服务端复制）。 */
type PickedFile = { name: string; mime: string } & ({ blob: Blob } | { srcPath: string });

/** 依据文件扩展名推断 MIME（Tauri 路径直传时没有浏览器提供的 MIME）。 */
function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp", ico: "image/x-icon",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg", mov: "video/quicktime",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", flac: "audio/flac", aac: "audio/aac",
    pdf: "application/pdf", txt: "text/plain", md: "text/markdown",
    json: "application/json", csv: "text/csv",
  };
  return map[ext] || "application/octet-stream";
}

/** 是否为图片扩展名（Tauri 选文件时需要读回内容做多模态内联）。 */
const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|svg|bmp|ico)$/i;

/** 用系统默认程序打开本地文件（plugin-opener；浏览器验证模式静默降级）。 */
async function openLocalFile(path: string) {
  try {
    const { openPath } = await import("@tauri-apps/plugin-opener");
    await openPath(path);
  } catch (err) {
    console.debug("[butler] 打开文件不可用:", err);
  }
}

/** 在文件管理器中定位本地文件（plugin-opener；浏览器验证模式静默降级）。 */
async function revealLocalFile(path: string) {
  try {
    const { revealItemInDir } = await import("@tauri-apps/plugin-opener");
    await revealItemInDir(path);
  } catch (err) {
    console.debug("[butler] 定位文件不可用:", err);
  }
}

/** 在 Canvas 工作台打开文件（交付物图片等统一入口，复用工作台预览器）。 */
function openInCanvas(path: string) {
  useSessionArtifactStore.getState().openFilePath(path);
}

/**
 * 文件消息卡片（微信式：扩展名徽标 + 文件名，点击用系统默认程序打开；悬浮
 * 出现「所在文件夹」定位）。管线传 `onOpen` 时改走 Canvas 工作台打开。
 */
function FileBubble({ path, onOpen }: { path: string; onOpen?: () => void }) {
  const name = fileNameOf(path);
  const ext = name.includes(".") ? name.split(".").pop()!.toUpperCase().slice(0, 4) : "FILE";
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={() => (onOpen ? onOpen() : void openLocalFile(path))}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          if (onOpen) onOpen();
          else void openLocalFile(path);
        }
      }}
      className="group flex w-[220px] cursor-pointer items-center gap-2.5 rounded-sm bg-[var(--butler-bubble-other-bg)] px-3 py-2.5 text-[var(--butler-bubble-other-text)] shadow-[var(--butler-bubble-shadow)] transition-[filter] hover:brightness-[0.97]"
    >
      <span className="flex size-9 shrink-0 items-center justify-center rounded-xs bg-[var(--color-bg-hover)] text-10 font-semibold text-[var(--color-text-secondary)]">
        {ext}
      </span>
      <Tooltip content={path} variant="multiline" side="top" wrapperClassName="min-w-0 flex-1">
        <span className="block truncate text-12">{name}</span>
      </Tooltip>
      <Tooltip content="显示所在文件夹" side="top">
        <button
          type="button"
          className="shrink-0 text-10 text-[var(--color-text-tertiary)] opacity-0 transition-opacity hover:text-[var(--color-accent)] group-hover:opacity-100"
          onClick={(e) => {
            e.stopPropagation();
            void revealLocalFile(path);
          }}
        >
          所在文件夹
        </button>
      </Tooltip>
    </div>
  );
}

/** 图片消息气泡（微信式直出预览；`onOpen` 传则点击在 Canvas 工作台打开，否则用系统看图）。 */
function ImageBubble({ path, onOpen }: { path: string; onOpen?: () => void }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <FileBubble path={path} onOpen={onOpen} />;
  return (
    <img
      src={getAssetUrl(path)}
      alt={fileNameOf(path)}
      className="max-h-[180px] max-w-[230px] cursor-pointer rounded-lg object-cover"
      onError={() => setFailed(true)}
      onClick={() => (onOpen ? onOpen() : void openLocalFile(path))}
    />
  );
}

/** 视频消息气泡（内联播放器；加载失败回退文件卡片）。 */
function VideoBubble({ path }: { path: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <FileBubble path={path} />;
  return (
    <video
      src={getAssetUrl(path)}
      controls
      preload="metadata"
      className="max-w-[230px] rounded-lg"
      onError={() => setFailed(true)}
    />
  );
}

/** 品牌 logo（仅空态欢迎页使用；消息行已去掉头像）。 */
const BUTLER_AVATAR_SRC = MAIN_AGENT_AVATAR;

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
function MessageItem({ entry, tight }: { entry: ButlerStreamEntry; tight: boolean }) {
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

/** 转委派（FR-4.2）：把建议动作作为指令回发给总管家会话，由它派发 worker。 */
export async function delegateToButler(item: { butlerSessionId?: string | null; suggestion?: string | null }) {
  const target = item.butlerSessionId ?? useButlerStore.getState().butlerSessionId;
  if (!target) return;
  const chat = useChatStore.getState();
  try {
    if (chat.currentSessionId !== target) {
      await chat.activateSession(target);
    }
    await useChatStore.getState().sendMessage(`请委派执行：${item.suggestion ?? ""}`);
  } catch (err) {
    console.error("[butler] 转委派失败:", err);
    // 失败必须可感知（UX 评审 P2-6）：toast 在主窗口与悬浮窗（本组件共用）
    // 均有挂载点，不静默吞错。
    useToastStore.getState().addToast("error", "转委派失败", apiErrorMessage(err));
  }
}

/** L3 系统通知 / L4 必达提醒：实现下沉到 utils（store 的全局事件处理也要用）。 */
export { sendSystemNotice, notifyEscalationOnce } from "../../utils/butlerNotify";

/** 跳主窗口到关联 worker 会话（悬浮窗 → 主窗口跨窗口协作的唯一入口）。 */
export async function focusWorkerSession(sessionId: string | null) {
  if (!sessionId) return;
  try {
    const { emit } = await import("@tauri-apps/api/event");
    await emit("butler:open-session", { sessionId });
    const win = getCurrentWebviewWindow();
    const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
    for (const w of await getAllWebviewWindows()) {
      if (w.label === "main") {
        await w.show();
        await w.setFocus();
      }
    }
    void win;
  } catch (err) {
    console.error("[butler] 跳转会话失败:", err);
    useToastStore.getState().addToast("error", "跳转会话失败", apiErrorMessage(err));
  }
}

/**
 * 打开主窗口「模型设置」（管家装配失败 → 未配置模型的引导入口，UX 评审
 * P0-1）：主窗口直接切视图；悬浮窗（独立 Webview）经事件委托主窗口处理，
 * 并把主窗口带到前台。
 */
export async function openModelSettings() {
  const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  if (isTauri) {
    try {
      const win = getCurrentWebviewWindow();
      if (win.label !== "main") {
        const { emit } = await import("@tauri-apps/api/event");
        await emit("butler:open-settings");
        const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
        for (const w of await getAllWebviewWindows()) {
          if (w.label === "main") {
            await w.show();
            await w.setFocus();
          }
        }
        return;
      }
    } catch (err) {
      console.debug("[butler] 跨窗口打开模型设置失败:", err);
    }
  }
  useAppViewStore.getState().openSettingsTab("model");
}

/**
 * 管家对话界面（共享）：上方对话流（加载更早消息 + 去头像消息行 + 智能滚底），
 * 下方一体化胶囊输入区。发现失败 / 未就绪 / 空对话各有引导态。
 *
 * `variant` 只影响内边距密度：`page` 用于管家视图/嵌入态，`overlay` 用于浮窗
 * （更紧凑）。草稿存在 `butlerStore.draft`，浮窗 ⇄ 嵌入切换不丢未发送内容。
 */
export function ButlerConversation({ variant = "page" }: { variant?: "page" | "overlay" }) {
  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const discovered = useButlerStore((s) => s.discovered);
  const conversation = useButlerStore((s) => s.conversation);
  const conversationHasMore = useButlerStore((s) => s.conversationHasMore);
  const conversationLoadingMore = useButlerStore((s) => s.conversationLoadingMore);
  // 最近一次装配失败原因（双通道：WS butler_activation 事件 + 发现端点轮询）
  // 与日志损坏行数——分别驱动未就绪差异化状态条（P0-1）与历史损坏提示（P2-4）。
  const activationError = useButlerStore((s) => s.activationError);
  const conversationCorrupted = useButlerStore((s) => s.conversationCorrupted);
  const running = useChatStore((s) => s.runningSessions);
  // 草稿提升到 store：浮窗 / 嵌入 / 管家视图三处共用同一份输入内容。
  const draft = useButlerStore((s) => s.draft);
  const setDraft = useButlerStore((s) => s.setDraft);
  // 待发送附件同样在 store：三态切换不丢；上传中禁发（避免只发出半批文件）。
  const attachments = useButlerStore((s) => s.attachments);
  const setAttachments = useButlerStore((s) => s.setAttachments);
  const [uploading, setUploading] = useState(false);
  // 附件上传失败提示（UX 评审 P1-6）：仅 UI 呈现，可在输入区上方关闭。
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  // 运行态乐观投影：发言后本地置忙、收到回复或 run_end 收尾——长回合期间
  // 输入区显示「思考中」并禁发（主窗口 runningSessions 快照可靠，悬浮窗面板
  // 靠本乐观态 + run_end 兜底）。
  const [butlerBusy, setButlerBusy] = useState(false);
  // 发送终态机（S1）：Submitting 门闩防连发；成功后才清草稿；失败保留内容并
  // 在对话流尾部追加本地错误行（不入日志）；离线转入单条待发缓冲，重连补发。
  const [submitting, setSubmitting] = useState(false);
  /** in-flight 同步门闩：state 更新是异步的，同一帧连按回车仍需 ref 挡住。 */
  const submittingRef = useRef(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [pendingSend, setPendingSend] = useState<{ text: string; attachments: Attachment[] } | null>(null);
  // 运行态活动条（S2）：只表达阶段与耗时，不暴露工具参数与结果。
  const [activity, setActivity] = useState<{
    label: string;
    startedAt: number;
    steps: number;
  } | null>(null);
  // 回合失败卡（S2）：仅 UI 呈现，不入对话日志；outcome 决定文案与动作。
  const [runFailure, setRunFailure] = useState<{ outcome: string; detail: string } | null>(null);
  // 无回复兜底（UX 评审 P1-3）：回合正常结束但对话流没有新增管家发言时置位，
  // 本地提示行（不入日志），给「重试末轮」入口。
  const [runNoReply, setRunNoReply] = useState(false);
  const [stopping, setStopping] = useState(false);
  const stoppingRef = useRef(false);
  // 运行中插话（S3）：对话界面即时落盘，agent loop 侧进入队列并在下一步注入；
  // 排队态完全由服务端事件驱动（input_queued / input_queued_cancelled / input_injected）。
  const [queued, setQueued] = useState<Array<{ id: string; text: string }>>([]);
  /** 每秒自增一次，仅用于强制重渲染刷新活动条「用时」。 */
  const [, setClock] = useState(0);
  const pendingRef = useRef<{ text: string; attachments: Attachment[] } | null>(null);
  const submitRef = useRef<(text: string, atts: Attachment[], online?: boolean) => void>(() => {});
  // 用户滚上去阅读时不抢视口：新消息只点亮「有新消息」，点它才回到底部。
  const {
    scrollRef,
    contentRef,
    atBottom,
    jumpToBottom,
  } = useChatScrollFollow({
    messages: conversation,
    sessionId: butlerSessionId ?? null,
    pendingApprovals: 0,
  });

  // 装配：发现 butler 会话（幂等）→ 拉对话日志尾部窗口。不激活会话——主窗口
  // 的 ChatView 由 currentSessionId 驱动，激活 butler 会话会劫持主界面路由；
  // 会话级订阅等由消费方按需自理（悬浮窗壳负责 activate + 设置 + 信箱）。
  useEffect(() => {
    void (async () => {
      await useButlerStore.getState().discover();
      await useButlerStore.getState().loadConversation();
    })();
  }, []);

  // 全局事件连接（S4：上移到 store，幂等 + 引用计数）：对话增量、信箱未读、
  // 会话发现与在线状态统一由 store 处理；本组件只消费派生状态并做重连补发。
  const connected = useButlerStore((s) => s.connected);
  useEffect(() => useButlerStore.getState().initGlobalEvents(), []);

  // 面板可见态：可见期间收到的管家发言不计未读；展开面板/切到对话即清零。
  useEffect(() => {
    const sync = () =>
      useButlerStore.getState().setPanelVisible(document.visibilityState === "visible");
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      useButlerStore.getState().setPanelVisible(false);
    };
  }, []);

  // 重连成功后对账：补齐断连期间的广播（含 Lagged 丢帧），并补发离线积压的
  // 唯一一条待发消息（S1：最多保留 1 条）。
  const prevConnectedRef = useRef(connected);
  useEffect(() => {
    const was = prevConnectedRef.current;
    prevConnectedRef.current = connected;
    if (!connected || was) return;
    void useButlerStore.getState().refreshConversation();
    const pending = pendingRef.current;
    if (pending) {
      pendingRef.current = null;
      setPendingSend(null);
      // 显式传 online=true：此时 store 的 connected 已翻转，但闭包里可能是旧值。
      submitRef.current(pending.text, pending.attachments, true);
    }
  }, [connected]);

  // butler 会话运行收尾：订阅 per-session 事件流。
  // - turn_start / run_end：运行态真值（置忙/清忙），失败终态落成失败卡；
  // - tool_call_start / step_end / provider_retrying：活动条阶段与耗时（S2），
  //   刻意不展示工具参数与结果，保持表达与执行分离；
  // - deliverables_presented：管家用内置 Present 宣告的交付坐标，汇总进工作台
  //   产物区（复用已有 Present 工具，不新增 butler 专属工具）。
  useEffect(() => {
    if (!butlerSessionId) return;
    const conn = connectEvents(butlerSessionId, {
      onEvent: (event) => {
        const e = event as {
          type?: string;
          name?: string;
          step?: number;
          attempt?: number;
          max_retries?: number;
          outcome?: string;
          errors?: string[];
          id?: string;
          text?: string;
          files?: Array<{ path?: string; display?: string; description?: string }>;
        };
        switch (e.type) {
          case "turn_start":
            setButlerBusy(true);
            setRunFailure(null);
            setRunNoReply(false);
            setActivity({ label: "正在理解你的需求…", startedAt: Date.now(), steps: 0 });
            return;
          case "tool_call_start": {
            const label = toolActivityLabel(e.name ?? "");
            setActivity((a) =>
              a ? { ...a, label } : { label, startedAt: Date.now(), steps: 0 },
            );
            return;
          }
          case "provider_retrying":
            setActivity((a) =>
              a
                ? { ...a, label: `模型服务波动，正在重试（${e.attempt ?? 1}/${e.max_retries ?? 1}）` }
                : a,
            );
            return;
          case "step_end":
            setActivity((a) => (a ? { ...a, steps: Math.max(a.steps, e.step ?? a.steps) } : a));
            return;
          case "input_queued": {
            const qid = e.id ?? "";
            if (!qid) return;
            const qtext = e.text ?? "";
            setQueued((q) =>
              q.some((x) => x.id === qid)
                ? q.map((x) => (x.id === qid ? { id: qid, text: qtext } : x))
                : [...q, { id: qid, text: qtext }],
            );
            return;
          }
          case "input_queued_updated": {
            const qid = e.id ?? "";
            const qtext = e.text ?? "";
            setQueued((q) => q.map((x) => (x.id === qid ? { id: qid, text: qtext } : x)));
            return;
          }
          case "input_injected":
          case "input_queued_cancelled": {
            const qid = e.id ?? "";
            setQueued((q) => q.filter((x) => x.id !== qid));
            return;
          }
          case "run_end": {
            setButlerBusy(false);
            setActivity(null);
            setStopping(false);
            stoppingRef.current = false;
            const outcome = e.outcome ?? "completed";
            setRunFailure(
              outcome === "completed"
                ? null
                : { outcome, detail: (e.errors?.[0] ?? "").slice(0, 160) },
            );
            // 对账后校验「有问无答」（UX 评审 P1-3）：回合正常结束但最后一条
            // 用户发言之后没有任何管家发言（事件丢失 / 模型空响应），本地兜底
            // 提示并可重试末轮；非 completed 终态交给失败卡表达。
            void useButlerStore
              .getState()
              .refreshConversation()
              .then(() => {
                if (outcome !== "completed") {
                  setRunNoReply(false);
                  return;
                }
                const list = useButlerStore.getState().conversation;
                let lastUserIdx = -1;
                for (let i = list.length - 1; i >= 0; i -= 1) {
                  if (list[i]?.role === "user") {
                    lastUserIdx = i;
                    break;
                  }
                }
                const replied =
                  lastUserIdx >= 0 &&
                  list.slice(lastUserIdx + 1).some((it) => it.role === "butler");
                setRunNoReply(lastUserIdx >= 0 && !replied);
              });
            return;
          }
          case "deliverables_presented":
            if (Array.isArray(e.files)) {
              useButlerStore.getState().pushPresented(
                e.files
                  .filter((f): f is { path: string; display?: string; description?: string } =>
                    Boolean(f?.path),
                  )
                  .map((f) => ({ path: f.path, display: f.display, description: f.description })),
                butlerSessionId,
              );
            }
            return;
          default:
            return;
        }
      },
    });
    return () => conn.close();
  }, [butlerSessionId]);

  // 活动条计时：阶段不变时每秒重渲染一次刷新「用时」。
  useEffect(() => {
    if (!activity) return;
    const timer = setInterval(() => setClock((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, [activity?.startedAt]);

  // 边车可能晚于窗口就绪：会话发现失败或返回空 id 时定时重试，直至发现成功
  // ——指数退避 3s 起、封顶 30s（UX 评审 P1-7），避免边车长时间未就绪时固定
  // 3s 高频轮询空转；effect 依赖变化自动清理定时器。
  useEffect(() => {
    if (butlerSessionId) return;
    let delay = 3000;
    let timer = 0;
    const tick = () => {
      void useButlerStore
        .getState()
        .discover()
        .then(() => {
          if (useButlerStore.getState().butlerSessionId) return;
          delay = Math.min(delay * 2, 30000);
          timer = window.setTimeout(tick, delay);
        });
    };
    timer = window.setTimeout(tick, delay);
    return () => window.clearTimeout(timer);
  }, [butlerSessionId]);

  const isRunning = butlerBusy || (butlerSessionId ? running.includes(butlerSessionId) : false);

  // 微信式消息时间轴：跨天插日期分隔（2026-11-09）；同日相邻消息间隔超过
  // 5 分钟插时间分隔（HH:MM）——避免每条都带时间戳的噪音。同一发言人连续
  // 发言用 tight 收紧间距（时间去分隔符会打断分组）。
  const timeline = useMemo(() => {
    const out: Array<
      | { key: string; type: "divider"; label: string }
      | { key: string; type: "msg"; entry: ButlerStreamEntry; tight: boolean }
    > = [];
    let prevDay: string | null = null;
    let prevMs = 0;
    let prevRole: string | null = null;
    for (const entry of conversation) {
      const d = tsDate(entry.ts);
      let tight = prevRole === entry.role;
      if (d) {
        const day = formatDay(d);
        if (day !== prevDay) {
          out.push({ key: `day-${entry.id}`, type: "divider", label: day });
          prevDay = day;
          prevMs = d.getTime();
          tight = false;
        } else if (d.getTime() - prevMs > 5 * 60 * 1000) {
          out.push({ key: `time-${entry.id}`, type: "divider", label: formatTime(d) });
          prevMs = d.getTime();
          tight = false;
        }
      }
      out.push({ key: entry.id, type: "msg", entry, tight });
      prevRole = entry.role;
    }
    return out;
  }, [conversation]);

  const canSend =
    Boolean(draft.trim() || attachments.length > 0) &&
    Boolean(butlerSessionId) &&
    !uploading &&
    !submitting;

  // 附件统一经 /v1/uploads 落盘，随发言提交给管家（图片内联进上下文、文档
  // 以 file:// 引用进入，管家用读类工具分析后决定派发）。统一落点是数据目录
  // 的 `uploads/`（保留原始文件名，同名加序号）：不受缓存清理影响，持久可回溯。
  const uploadFiles = async (files: PickedFile[]) => {
    if (files.length === 0) return;
    setUploading(true);
    setUploadError(null);
    try {
      const added: Attachment[] = [];
      for (const f of files) {
        const resp = "srcPath" in f
          ? await filesApi.uploadFromPath(f.srcPath, f.name, f.mime)
          : await filesApi.upload(f.blob, f.name, f.mime);
        added.push({
          id: `butler-att-${Date.now()}-${added.length}`,
          name: resp.name,
          path: resp.path,
          type: resp.mime_type,
          mimeType: resp.mime_type,
          url: "blob" in f ? URL.createObjectURL(f.blob) : "",
          size: resp.size,
        });
      }
      setAttachments([...useButlerStore.getState().attachments, ...added]);
    } catch (err) {
      console.error("[butler] 附件上传失败:", err);
      // 用户必须可感知（UX 评审 P1-6）：输入区上方提示，发送流程不受影响。
      setUploadError(apiErrorMessage(err));
    } finally {
      setUploading(false);
    }
  };

  // 选择附件：Tauri 走系统选择器（图片读回内容多模态内联，文档只传本地路径
  // 由服务端复制），浏览器验证模式回退 <input type="file">。
  const pickAttachments = async () => {
    try {
      const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
      if (!isTauri) {
        const picked = await new Promise<File[]>((resolve) => {
          const input = document.createElement("input");
          input.type = "file";
          input.multiple = true;
          input.onchange = () => resolve(Array.from(input.files ?? []));
          input.click();
        });
        await uploadFiles(
          picked.map((f) => ({ name: f.name, mime: f.type || mimeFromName(f.name), blob: f })),
        );
        return;
      }
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({ multiple: true, title: "选择文件" });
      if (!selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      const files: PickedFile[] = [];
      for (const p of paths) {
        const name = fileNameOf(p);
        if (IMAGE_EXT_RE.test(name)) {
          const res = await fetch(getAssetUrl(p));
          if (!res.ok) throw new Error(`读取文件失败: ${p}`);
          const blob = await res.blob();
          files.push({ name, mime: blob.type || mimeFromName(name), blob });
        } else {
          files.push({ name, mime: mimeFromName(name), srcPath: p });
        }
      }
      await uploadFiles(files);
    } catch (err) {
      console.error("[butler] 选择附件失败:", err);
      // 读文件/选文件失败同样上浮（UX 评审 P1-6），不让用户误以为已添加。
      setUploadError(apiErrorMessage(err));
    }
  };

  // 拖入文件上传：仅对携带文件的拖拽生效（不干扰内部节点拖拽）。
  const onDragOver = (e: ReactDragEvent) => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    setDragOver(true);
  };
  const onDragLeave = (e: ReactDragEvent) => {
    // dragleave 在移入/移出子元素时也会触发，仅在真正离开输入区时复位高亮。
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    setDragOver(false);
  };
  const onDrop = (e: ReactDragEvent) => {
    e.preventDefault();
    setDragOver(false);
    const files = Array.from(e.dataTransfer.files);
    if (files.length === 0) return;
    void uploadFiles(
      files.map((f) => ({ name: f.name, mime: f.type || mimeFromName(f.name), blob: f })),
    );
  };

  // 离线缓冲：只保留 1 条（恢复后一次性灌入大量过期指令弊大于利）；再发时
  // 保留当前草稿并提示，不覆盖已排队的内容。
  const queuePending = (text: string, atts: Attachment[]) => {
    if (pendingRef.current) {
      setSendError("已有 1 条消息在等待连接恢复后发送，请稍候再发。");
      return;
    }
    const payload = { text, attachments: atts };
    pendingRef.current = payload;
    setPendingSend(payload);
    setDraft("");
    if (atts.length > 0) {
      const sent = new Set(atts.map((a) => a.id));
      setAttachments(useButlerStore.getState().attachments.filter((a) => !sent.has(a.id)));
    }
  };

  // 发送核心（S1 状态机）：Submitting 门闩 → 离线进缓冲 → POST → 成功才清草稿，
  // 失败保留输入内容并在对话流尾部给出可重试的本地错误行。
  // `online` 供重连补发显式覆盖（WS 回调闭包里的 connected 是旧值）。
  const submit = async (text: string, atts: Attachment[], online: boolean = connected) => {
    if (!butlerSessionId) return;
    if (!text.trim() && atts.length === 0) return;
    if (submittingRef.current) return;
    if (!online) {
      queuePending(text, atts);
      return;
    }
    submittingRef.current = true;
    setSubmitting(true);
    setSendError(null);
    try {
      const { entries } = await butlerApi.sendToConversation(
        text,
        atts.map((a) => ({ name: a.name, path: a.path ?? "", type: a.mimeType || a.type })),
      );
      // 成功后才清空：期间用户若已改动草稿则保留新内容，只移除已发送的附件。
      if (useButlerStore.getState().draft === text) setDraft("");
      if (atts.length > 0) {
        const sent = new Set(atts.map((a) => a.id));
        setAttachments(useButlerStore.getState().attachments.filter((a) => !sent.has(a.id)));
      }
      for (const entry of entries ?? []) useButlerStore.getState().pushConversation(entry);
      setButlerBusy(true);
      setRunNoReply(false);
      // 发送成功后对账一次：覆盖「回复先于发送响应到达但事件丢失」的缺口。
      void useButlerStore.getState().refreshConversation();
    } catch (err) {
      console.error("[butler] 发言发送失败:", err);
      setSendError(apiErrorMessage(err));
      // 内容不丢：正常失败时草稿仍在输入区；离线缓冲补发失败时草稿已清空，
      // 这里把文本与附件退回输入区（同 id 附件去重后前置）。
      if (!useButlerStore.getState().draft) setDraft(text);
      if (atts.length > 0) {
        const current = useButlerStore.getState().attachments;
        const ids = new Set(current.map((a) => a.id));
        const restore = atts.filter((a) => !ids.has(a.id));
        if (restore.length > 0) setAttachments([...restore, ...current]);
      }
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };
  submitRef.current = (text, atts, online) => void submit(text, atts, online);

  const send = () => {
    if (submitting) return;
    void submit(draft, attachments);
  };

  // 重试直接用输入区当前内容（失败后草稿与附件都保留着），不重放旧快照。
  const retrySend = () => {
    if (pendingRef.current) return;
    setSendError(null);
    send();
  };

  // 停止本轮（S2）：后端中断能力已存在；终态以 run_end(interrupted) 收尾，
  // 不做乐观移除，避免中断请求失败时状态错乱。
  const stopRun = async () => {
    if (!butlerSessionId || stoppingRef.current) return;
    stoppingRef.current = true;
    setStopping(true);
    try {
      await sessionsApi.interrupt(butlerSessionId);
    } catch (err) {
      stoppingRef.current = false;
      setStopping(false);
      setSendError(apiErrorMessage(err));
    }
  };

  // 失败卡动作：重试走会话级「重试末轮」（不新增用户提问）；复制只复制错误详情。
  const retryRun = async () => {
    // 失败卡与「无回复兜底卡」共用重试末轮入口。
    if (!butlerSessionId || (!runFailure && !runNoReply)) return;
    setRunFailure(null);
    setRunNoReply(false);
    setActivity({ label: "正在重试…", startedAt: Date.now(), steps: 0 });
    try {
      await sessionsApi.retry(butlerSessionId);
    } catch (err) {
      setActivity(null);
      setSendError(apiErrorMessage(err));
    }
  };

  const copyFailureDetail = () => {
    if (!runFailure?.detail) return;
    void navigator.clipboard?.writeText(runFailure.detail).catch(() => {});
  };

  // 撤回待注入插话（S3）：服务端 409（已注入 / 不在队列）也按「已消费」处理，
  // 本地以服务端状态为准移除 chip，不做乐观回滚。
  const cancelQueued = async (itemId: string) => {
    if (!butlerSessionId) return;
    try {
      await sessionsApi.cancelSteering(butlerSessionId, itemId);
    } catch (err) {
      console.debug("[butler] 撤回插话未生效:", err);
    } finally {
      setQueued((q) => q.filter((x) => x.id !== itemId));
    }
  };

  // 「加载更早消息」：prepend 后按新增高度差锚定滚动位置（微信式，
  // 视口停在被加载的旧消息上，不跳底）。
  const loadMoreWithAnchor = async () => {
    const el = scrollRef.current;
    const prevHeight = el?.scrollHeight ?? 0;
    await useButlerStore.getState().loadMoreConversation();
    requestAnimationFrame(() => {
      if (el) el.scrollTop = el.scrollHeight - prevHeight;
    });
  };

  const activityElapsed = activity ? formatElapsed(Date.now() - activity.startedAt) : "";
  const failureIsStop = runFailure?.outcome === "interrupted";
  const failureTitle = !runFailure
    ? ""
    : failureIsStop
      ? "已停止"
      : runFailure.outcome === "max_turns_exceeded"
        ? "本轮步数上限"
        : "本轮失败";
  const failureBody = !runFailure
    ? ""
    : failureIsStop
      ? "本轮已停止，可继续输入新指令。"
      : runFailure.outcome === "max_turns_exceeded"
        ? "已达到本轮最大步数，建议拆分任务后重发。"
        : runFailure.detail || "模型调用失败，请稍后重试。";

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* 聊天区：浅灰底 + 居中日期/时间分隔；管家为无气泡正文，用户为右侧胶囊 */}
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
              onClick={() => void loadMoreWithAnchor()}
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
        ) : conversation.length === 0 ? (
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
                    onClick={() => void retryRun()}
                    disabled={!butlerSessionId}
                  >
                    重试
                  </button>
                )}
                {runFailure.detail ? (
                  <button
                    type="button"
                    className={`${failureIsStop ? "ml-auto" : ""} text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]`}
                    onClick={copyFailureDetail}
                  >
                    复制错误
                  </button>
                ) : null}
                <button
                  type="button"
                  className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                  onClick={() => setRunFailure(null)}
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
                  onClick={() => void retryRun()}
                  disabled={!butlerSessionId}
                >
                  重试
                </button>
                <button
                  type="button"
                  className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                  onClick={() => setRunNoReply(false)}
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
                    onClick={retrySend}
                    disabled={submitting}
                  >
                    重试
                  </button>
                )}
                <button
                  type="button"
                  className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                  onClick={() => setSendError(null)}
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

      {/* 输入区：微信式（附件 chip 行 + 浅色输入框 + 右侧「发送」按钮）；整块可拖入文件上传 */}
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
                    onClick={() => void cancelQueued(q.id)}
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
              onClick={() => setUploadError(null)}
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
                onRemove={() => setAttachments(attachments.filter((x) => x.id !== a.id))}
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
              onClick={() => void pickAttachments()}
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
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  send();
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
                onClick={() => void stopRun()}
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
              onClick={send}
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
    </div>
  );
}
