import { Fragment, memo, useState } from "react";
import { User, Loader2, Brain, FileText, Shrink, Copy, Check, Pencil, X, Zap, RotateCw, Clock, GitBranch, AlertTriangle, ChevronDown, ChevronUp, ArrowRight, CircleMinus, Play } from "lucide-react";
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";
import { isImageAvatar } from "../../constants/userAvatars";
import { useAuthStore } from "../../store/authStore";
import { Message } from "../../types/chat";
import { Markdown } from "../common/Markdown";
import { ErrorBoundary } from "../common/ErrorBoundary";
import { AttachmentCard } from "../common/AttachmentCard";
import { FileChip } from "../common/FileChip";
import { InlineTokenRenderer } from "../common/InlineTokenRenderer";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { Collapse } from "../common/Collapse";
import { Tooltip } from "../common/Tooltip";
import { COMPACT_RUNNING_TEXT, COMPACT_AUTO_TEXT } from "../../store/chatEventApplier";
import { TeamDeliverablesCard } from "./TeamDeliverablesCard";

interface MessageItemProps {
  message: Message;
  isLast: boolean;
  isLoading: boolean;
  /** 作为 TurnGroup 的组外回答时隐藏头像（整个 turn 只保留折叠头一个头像） */
  hideAvatar?: boolean;
  /** 助手消息 sender 兜底（主线程按当前会话绑定智能体显示；缺省 "Ava"） */
  senderFallback?: string;
  /** 用户消息「编辑」回调：把消息内容回填到输入框 */
  onEditMessage?: (content: string) => void;
  /** 消息「分支」回调：从该消息创建独立分支会话（复制截至该消息的历史），仅助手消息显示 */
  onForkMessage?: (message: Message) => void;
  /** 失败回合「重试」回调（可重试错误回合合成的错误回复气泡）：传入即在操作行分支按钮右侧渲染重试按钮 */
  onRetry?: () => void;
  /** 上下文超限错误回合「继续」回调：发送"继续"让引擎压缩后接续本轮（替代手动输入），
   *  仅错误归类 recoverable=continue 时由 TurnGroup 传入，与重试按钮并排渲染 */
  onContinue?: () => void;
  /** 不渲染悬停操作行（子智能体分支内消息无需复制/编辑，且隐藏占位会增大视觉间隔） */
  hideActions?: boolean;
  /** 取消一条待注入插话（queued 气泡 hover X 按钮） */
  onCancelSteering?: () => void;
  /** 编辑一条待注入插话文本（queued 气泡内联编辑保存回调） */
  onEditSteering?: (text: string) => void;
  /** 气泡下方附加内容（本轮交付卡片）：渲染在内容与操作行之间（对齐 dsh turn-tail：tail 在操作行之上） */
  belowContent?: React.ReactNode;
  /** 操作行显隐模式（对齐 dsh actions-reveal）：always 常显；hover 仅悬停/聚焦时显示
   *  （仅 hover 设备生效，触屏常显）。缺省 always（子面板等未传调用点保持常显）。 */
  actionsReveal?: "always" | "hover";
  /** 团队交付卡片的 Canvas 预览坐标（团队工作空间路径）：传入时成员交付卡片
   *  「打开」走画布内嵌预览；缺省（主聊天）走系统默认程序。 */
  deliverableWorkspacePath?: string;
}

/** 消息操作按钮：复制（Copy→Check 反馈）、可选分支（仅助手消息）、可选重试与可选编辑。 */
function MessageActions({ content, onEdit, onFork, forkUnavailable, onRetry, onContinue }: { content: string; onEdit?: () => void; onFork?: () => void; forkUnavailable?: string; onRetry?: () => void; onContinue?: () => void }) {
  const { copied, copyText } = useCopyFeedback();
  const btn =
    "flex h-6 w-6 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]";
  return (
    <div className="flex items-center gap-0.5">
      <Tooltip content="复制" side="top">
        <button type="button" className={btn} aria-label="复制" onClick={() => void copyText(content)}>
          {copied ? <Check size={12} className="text-[var(--color-accent)]" /> : <Copy size={12} />}
        </button>
      </Tooltip>
      {/* 分支按钮（对齐 dsh branchUnavailable）：不可用时置灰可见并说明原因，不隐藏占位。 */}
      {(onFork || forkUnavailable) && (
        <Tooltip content={forkUnavailable ?? "从这条消息创建新分支"} side="top">
          <button
            type="button"
            className={
              forkUnavailable
                ? `${btn} cursor-default opacity-40 hover:bg-transparent hover:text-[var(--color-text-tertiary)]`
                : btn
            }
            aria-label={forkUnavailable ?? "从这条消息创建新分支"}
            aria-disabled={forkUnavailable !== undefined || undefined}
            onClick={forkUnavailable ? undefined : onFork}
          >
            <GitBranch size={12} />
          </button>
        </Tooltip>
      )}
      {onRetry && (
        <Tooltip content="重试" side="top">
          <button type="button" className={btn} aria-label="重试" onClick={onRetry}>
            <RotateCw size={12} />
          </button>
        </Tooltip>
      )}
      {/* 上下文超限错误回合专属：「继续」发送"继续"文本触发引擎压缩接续（对齐 dsh 手动续跑） */}
      {onContinue && (
        <Tooltip content="继续：压缩上下文后接续本轮任务" side="top">
          <button type="button" className={btn} aria-label="继续" onClick={onContinue}>
            <Play size={12} />
          </button>
        </Tooltip>
      )}
      {onEdit && (
        <Tooltip content="编辑" side="top">
          <button type="button" className={btn} aria-label="编辑" onClick={onEdit}>
            <Pencil size={12} />
          </button>
        </Tooltip>
      )}
    </div>
  );
}

function MessageItemInner({ message, isLoading, hideAvatar, senderFallback, onEditMessage, onForkMessage, onRetry, onContinue, hideActions, onCancelSteering, onEditSteering, belowContent, actionsReveal, deliverableWorkspacePath }: MessageItemProps) {
  const isUser = message.role === "user";
  // 用户头像：设置页个人资料选定的图片头像（预置/上传），未设置时回退 User 图标。
  const userAvatar = useAuthStore((s) => s.user?.avatar ?? null);
  // queued 插话内联编辑态：编辑中文本暂存编辑器，取消编辑恢复原文展示。
  const [editingSteer, setEditingSteer] = useState(false);
  const [steerDraft, setSteerDraft] = useState("");
  const isQueuedSteer = message.steerState === "queued";
  // 斜杠命令气泡（/compact 等）：以图标 + 命令名的 pill 呈现（对齐 ⚡compact 运行卡片
  // 的命令 pill 样式），不再渲染为普通文本气泡。
  const isCompactCommand = isUser && message.content.trim() === "/compact";
  // goal 自动续跑轮（引擎按 `TranscriptSource::Goal` 注入的「继续目标」指令）：
  // 渲染为带轮次的轻量 pill，不呈现为「我」说的话，也不提供编辑/复制操作——
  // 文案是引擎提示词，用户无改写入入口（要改目标走 GoalBar / `/goal`）。
  const goalRound = isUser ? message.goalRound : undefined;
  // 分支锚点须为 transcript uuid（ava- 前缀）：live 发送的本地气泡是临时 id
  // （msg-N，尚未落盘），切会话/刷新后被服务端 id 替换后才可分支。
  // 仅助手消息提供分支按钮（用户消息不需要）。
  const forkable = !hideActions && !isQueuedSteer && message.id.startsWith("ava-");
  // 分支呈现形态对齐 dsh branchUnavailable（置灰可见 + title 说明）：仅用于 live 临时 id
  // （msg-N）未落盘的短暂窗口，落盘替换为 ava- 后自动可用。分支能力不随轮次收窄——
  // 任意已完成消息均可作为分支锚点（有意区别于 dsh 仅末轮可分支的产品语义）。
  const branchReason = onForkMessage && !forkable ? "回答完成后可创建分支" : undefined;

  if (message.role === "notice") {
    const kind = message.notice?.kind;
    // 压缩运行卡片：manual（用户 /compact）与 auto（引擎自动压缩）统一为
    // 过程区灰色内联行 + 状态分隔线——notice 本就经 groupTurns 落入 TurnGroup
    // 过程块，无需伪装助手应答；命令 pill 已由 user `/compact` 消息自身承载。
    // 压缩终态仅更新 status 文案（历史对话压缩中/已压缩/压缩失败）。
    if (kind === "compact_running") {
      const manual = message.notice?.compactSource === "manual";
      // 转正后 content 切终态文案（已压缩 / 失败 / 中止），此时不再显示进行时提示行。
      const settled = message.content.trim() !== COMPACT_RUNNING_TEXT && message.content.trim() !== COMPACT_AUTO_TEXT;
      return (
        <div className="space-y-3 py-1">
          {!settled && (
            <div className="flex items-center gap-2 text-12 text-[var(--color-text-tertiary)]">
              <Zap size={12} className="shrink-0 animate-pulse" />
              <span className="min-w-0 truncate">
                {manual ? "正在压缩历史对话…" : "上下文占用过高，正在自动压缩历史对话…"}
              </span>
            </div>
          )}
          <NoticeDivider label={message.notice?.text ?? "历史对话压缩中"} />
        </div>
      );
    }
    // 「任务已手动终止」标记行（run 终态 result=interrupted 的单一投影，
    // live message_upserted 与 reload 同源）：轮尾折叠行，展开显示补充说明
    //（对齐参考设计 ⊖ 行形态；中断轮的 Aborted assistant 不落盘，本行即终止事实）。
    if (kind === "interrupted") {
      return <InterruptedMarker />;
    }
    // 模型请求重试行（独立渲染兜底；常规路径经 groupTurns 挂入轮次过程区）：
    // 灰色内联行，旋转 = 重试中，静态 = 已收敛。
    if (kind === "provider_retrying" || kind === "provider_retrying_done") {
      const open = kind === "provider_retrying";
      return (
        <div className="flex items-center gap-2 py-1 text-12 text-[var(--color-text-tertiary)]">
          {open ? (
            <Loader2 size={12} className="shrink-0 animate-spin" />
          ) : (
            <RotateCw size={12} className="shrink-0" />
          )}
          <span className="min-w-0 truncate">{message.notice?.text}</span>
        </div>
      );
    }
    // 输出截断警示行（Length 且无有效回复）：warning 色 icon 承载警示语义，
    // 文字保持浅灰单行（状态用示意 icon + 颜色表达，不做加粗强调）。
    if (kind === "turn_truncated") {
      return (
        <div className="flex items-center gap-2 py-1 text-12 text-[var(--color-text-tertiary)]">
          <AlertTriangle size={12} className="shrink-0 text-[var(--color-warning)]" />
          <span className="min-w-0 truncate">{message.notice?.text}</span>
        </div>
      );
    }
    // 团队动作事实（成员的看板/共识变更）：居中轻量文本行——成员名加动作描述，
    // 无分隔线无卡片（与 system 阶段分隔区分），保持克制不抢占成员输出视觉位。
    if (kind === "team_action") {
      return (
        <div className="flex justify-center px-8 py-0.5">
          <span className="max-w-full text-center text-12 leading-5 text-[var(--color-text-tertiary)]">
            {message.sender && (
              <span className="font-medium text-[var(--color-text-secondary)]">
                {message.sender}{" "}
              </span>
            )}
            {message.notice?.text}
          </span>
        </div>
      );
    }
    // 团队成员交付宣告（Present 成功中继）：sender + 交付文件卡片（路径可打开），
    // content 为 JSON 载荷（files 坐标）；解析失败静默降级为 notice 文本行。
    if (kind === "team_deliverables") {
      return (
        <div className="space-y-0.5 py-0.5">
          {message.sender && (
            <div className="text-center text-12 leading-5 text-[var(--color-text-tertiary)]">
              <span className="font-medium text-[var(--color-text-secondary)]">
                {message.sender}
              </span>{" "}
              交付了以下文件
            </div>
          )}
          <TeamDeliverablesCard content={message.content} workspacePath={deliverableWorkspacePath} />
        </div>
      );
    }
    // 成员消息（TeamSendMessage）：target 存在 → sender→target 双徽标定向气泡；
    // target 缺省 → 公共消息，渲染为成员公开发言气泡（群聊式，全员可见）。
    // content 为 JSON 载荷（sender/target/正文）；解析失败降级为原始文本气泡。
    if (kind === "team_direct_message") {
      let msg: { sender_name?: string; target_name?: string; content?: string } = {};
      try {
        msg = JSON.parse(message.content) as typeof msg;
      } catch {
        /* 解析失败降级 */
      }
      const senderName = msg.sender_name ?? message.sender ?? "成员";
      // 公共消息：无 target，按自然聊天形态渲染（头像 + 昵称 + 正文，无类型徽标）。
      if (!msg.target_name) {
        return (
          <div className="flex gap-3 px-2 py-1">
            <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-11 font-semibold text-[var(--color-accent)]">
              {senderName.charAt(0).toUpperCase()}
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-12 font-semibold text-[var(--color-text-primary)]">
                {senderName}
              </div>
              {msg.content && (
                <div className="mt-1 break-words text-13 leading-5 text-[var(--color-text-primary)]">
                  <Markdown content={msg.content} />
                </div>
              )}
            </div>
          </div>
        );
      }
      // 定向消息：自然聊天形态——头像 + 「发送者 → 接收者」+ 正文，无类型标签。
      return (
        <div className="flex gap-3 px-2 py-1">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-[var(--color-bg-active)] text-11 font-semibold text-[var(--color-text-tertiary)]">
            {senderName.charAt(0).toUpperCase()}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1 text-12 text-[var(--color-text-tertiary)]">
              <span className="font-semibold text-[var(--color-text-primary)]">
                {senderName}
              </span>
              <ArrowRight size={11} className="shrink-0" />
              <span className="font-medium text-[var(--color-text-secondary)]">
                {msg.target_name}
              </span>
            </div>
            {msg.content && (
              <div className="mt-1 break-words text-13 leading-5 text-[var(--color-text-primary)]">
                <Markdown content={msg.content} />
              </div>
            )}
          </div>
        </div>
      );
    }
    // 工具结果裁剪（确定性段）：居中轻量文本行（无分隔线）——常规清理不抢占
    // 视觉位，对齐团队动作行的克制形态。
    if (kind === "tool_pruned") {
      return (
        <div className="flex justify-center px-8 py-0.5">
          <span className="max-w-full text-center text-12 leading-5 text-[var(--color-text-tertiary)]">
            {message.notice?.text}
          </span>
        </div>
      );
    }
    // 系统通知：居中横向分隔线。压缩类通知用固定短文案（摘要正文不进消息流）；
    // compacted 携带前后 token 时追加回显（openclaw tokensBefore/After 契约），
    // 折叠条数随在（对齐 dsh「已压缩 N 条历史记录」）。
    // 整窗切换（new_context）为隐藏审计 notice，不进入渲染（isHiddenNoticeKind 过滤）。
    const isInstructions = kind === "instructions";
    const COMPACT_LABELS: Record<string, string> = {
      compacting: "历史对话压缩中",
      compacted: "历史对话已压缩",
      // kind 与引擎落盘一致（ava-server session_run/compaction.rs），live 与 reload 同构。
      compact_failed: "历史对话压缩失败",
      compaction_cancelled: "压缩已中止",
    };
    const compactLabel = kind ? COMPACT_LABELS[kind] : undefined;
    const compactTokens = kind === "compacted" ? message.notice?.compact : undefined;
    const fmtK = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(1).replace(/\.0$/, "")}K` : `${n}`);
    const countSuffix =
      compactTokens?.count != null && compactTokens.count > 0 ? ` · ${compactTokens.count} 条` : "";
    const tokenSuffix =
      compactTokens && compactTokens.pre > 0
        ? `${countSuffix} · ${fmtK(compactTokens.pre)} → ${fmtK(compactTokens.post)} tokens`
        : "";
    const label = isInstructions
      ? message.notice?.text || "已加载项目指令"
      : (compactLabel ?? message.notice?.text ?? "上下文已压缩");
    if (compactLabel) {
      return (
        <div className="flex justify-center py-1">
          <NoticeDivider label={`${label}${tokenSuffix}`} />
        </div>
      );
    }
    const Icon = isInstructions ? FileText : Shrink;
    return (
      <div className="flex justify-center py-1">
        <div className="flex w-full items-center gap-2 text-12 text-[var(--color-text-tertiary)]">
          <span className="h-px flex-1 bg-[var(--color-border-default)]" />
          <Icon size={12} className="shrink-0" />
          <span className="shrink-0">{label}</span>
          <span className="h-px flex-1 bg-[var(--color-border-default)]" />
        </div>
      </div>
    );
  }

  return (
    <div className={`flex gap-3 ${isUser ? "flex-row-reverse" : ""}`}>
      {!hideAvatar && (
        <div
          className={`shrink-0 w-[var(--message-avatar-size)] h-[var(--message-avatar-size)] rounded-full flex items-center justify-center ${
            isUser ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]" : "bg-[var(--color-bg-active)] text-[var(--color-text-secondary)]"
          }`}
        >
          {isUser ? (
            isImageAvatar(userAvatar) ? (
              <img src={userAvatar ?? undefined} alt="我" className="h-full w-full rounded-full object-cover" />
            ) : (
              <User size={15} />
            )
          ) : (
            <img src={MAIN_AGENT_AVATAR} alt="Ava" className="h-full w-full rounded-full object-cover" />
          )}
        </div>
      )}
      <div
        className={`group/msg flex-1 min-w-0 ${isUser ? "text-right" : ""}`}
        data-actions-reveal={actionsReveal ?? "always"}
      >
        {!hideAvatar && (
          <div className="text-11 font-semibold text-[var(--color-text-tertiary)] mb-1">
            {isUser ? (goalRound !== undefined ? "自动续跑" : "我") : (message.sender ?? senderFallback ?? "Ava")}
          </div>
        )}
        <div className={isUser ? "inline-block max-w-[72%] text-left" : ""}>
          {/* 插话（steer）待注入标记：queued = 已入队，等引擎 input_injected 转正。
              标签按通道区分：steer 插话（本轮注入）/ queue 排队（下一轮注入）。
              hover 出编辑/删除控件；编辑态内联 textarea 就地改写。 */}
          {isQueuedSteer && !editingSteer && (
            <div className="flex items-center gap-1 justify-end mb-0.5 text-11 text-[var(--color-text-tertiary)]">
              <Clock size={11} />
              <span>{message.steerChannel === "steer" ? "插话 · 等待注入" : "排队 · 会话结束后自动发送"}</span>
              {(onCancelSteering || onEditSteering) && (
                <span className="ml-1 hidden group-hover/msg:flex items-center gap-0.5">
                  {onEditSteering && (
                    <Tooltip content="编辑插话" side="top">
                      <button
                        type="button"
                        aria-label="编辑插话"
                        className="rounded-sm p-0.5 hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
                        onClick={() => {
                          setSteerDraft(message.content);
                          setEditingSteer(true);
                        }}
                      >
                        <Pencil size={11} />
                      </button>
                    </Tooltip>
                  )}
                  {onCancelSteering && (
                    <Tooltip content="取消插话" side="top">
                      <button
                        type="button"
                        aria-label="取消插话"
                        className="rounded-sm p-0.5 hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
                        onClick={onCancelSteering}
                      >
                        <X size={11} />
                      </button>
                    </Tooltip>
                  )}
                </span>
              )}
            </div>
          )}
          {isQueuedSteer && editingSteer && (
            <div className="mb-1 w-[min(28rem,100%)] text-left">
              <textarea
                className="w-full resize-none field-sm px-2 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                rows={Math.min(6, Math.max(2, steerDraft.split("\n").length))}
                value={steerDraft}
                autoFocus
                onChange={(e) => setSteerDraft(e.target.value)}
                onKeyDown={(e) => {
                  // Enter 发送（Shift+Enter 换行，与主输入框一致）；Esc 放弃编辑。
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    const next = steerDraft.trim();
                    if (next) onEditSteering?.(next);
                    setEditingSteer(false);
                  } else if (e.key === "Escape") {
                    setEditingSteer(false);
                  }
                }}
              />
              <div className="mt-1 flex justify-end gap-1 text-11">
                <button
                  type="button"
                  className="rounded-sm px-2 py-0.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
                  onClick={() => setEditingSteer(false)}
                >
                  取消
                </button>
                <button
                  type="button"
                  className="rounded-sm bg-[var(--color-accent)] px-2 py-0.5 font-medium text-white hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                  disabled={!steerDraft.trim()}
                  onClick={() => {
                    onEditSteering?.(steerDraft.trim());
                    setEditingSteer(false);
                  }}
                >
                  保存
                </button>
              </div>
            </div>
          )}
          <div
            className={`msg-bubble ${isUser && !isCompactCommand && goalRound === undefined ? "bg-[var(--color-bg-input)] rounded-xl px-4 py-2.5" : ""} ${
              message.steerState === "queued" ? "opacity-60" : ""
            }`}
          >
            {!isUser && message.thinking && (
              <ThinkingBlock thinking={message.thinking} streaming={isLoading} />
            )}
            {message.attachments && message.attachments.length > 0 && !isUser && (
              <div className="flex flex-wrap gap-2">
                {message.attachments.map((a) => (
                  <AttachmentCard key={a.id || a.name} attachment={a} />
                ))}
              </div>
            )}
            {isUser ? (
              goalRound !== undefined ? (
                <Tooltip content="引擎按当前目标自动续跑注入的指令">
                  <div className="inline-flex items-center gap-1.5 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-active)] px-3 py-1.5 text-12 text-[var(--color-text-secondary)]">
                    <RotateCw size={12} className="shrink-0" />
                    <span>继续目标 · 第 {goalRound} 轮</span>
                  </div>
                </Tooltip>
              ) : isCompactCommand ? (
                <div className="inline-flex items-center gap-1.5 rounded-full border border-[var(--color-accent)]/25 bg-[var(--color-accent-subtle)] px-3 py-1.5 text-12 font-medium text-[var(--color-accent)]">
                  <Zap size={12} className="shrink-0" />
                  <span>compact</span>
                </div>
              ) : (
                <UserMessageText
                  content={message.content}
                  leading={
                    message.attachments && message.attachments.length > 0 ? (
                      <>
                        {message.attachments.map((a) => (
                          <Fragment key={a.id || a.name}>
                            <FileChip attachment={a} />{" "}
                          </Fragment>
                        ))}
                      </>
                    ) : undefined
                  }
                />
              )
            ) : (
              <Markdown content={message.content} className={isLoading ? "streaming-prose" : undefined} />
            )}
            {isLoading && isUser === false && (
              <div className="flex items-center gap-2 text-[var(--color-text-tertiary)] mt-2">
                <Loader2 size={14} className="animate-spin" />
                <span className="text-12">正在思考...</span>
              </div>
            )}
          </div>
          {/* 操作行（气泡外部下方，ChatGPT 风格）：显隐由 actionsReveal 门控，用户消息含复制/编辑。 */}
          {isUser && !hideActions && goalRound === undefined && (
            <div className="msg-actions mt-1 flex justify-end">
              <MessageActions
                content={message.content}
                onEdit={onEditMessage ? () => onEditMessage(message.content) : undefined}
              />
            </div>
          )}
        </div>
        {/* 附加内容（本轮交付卡片）：置于内容与操作行之间（对齐 dsh turn-tail，tail 在操作行之上） */}
        {!isUser && belowContent}
        {!isUser && !isLoading && !hideActions && message.content.trim() && (
          <div className="msg-actions mt-1 flex">
            <MessageActions
              content={message.content}
              onFork={forkable && onForkMessage ? () => onForkMessage(message) : undefined}
              forkUnavailable={branchReason}
              onRetry={onRetry}
              onContinue={onContinue}
            />
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * 消息级渲染兜底：单条消息的渲染异常（工具调用解析、附件预览等非 markdown 路径，
 * markdown 本身已由 Markdown 内部兜底）只降级为本条消息内的错误卡片，
 * 不炸掉整个消息列表。
 *
 * memo：过程区数百条 notice 行的 message 对象身份稳定（store 仅替换被变更消息），
 * 未变行浅比较即 bail；user 气泡/回答路径携带回调 props，身份不稳定时照常渲染。
 */
export const MessageItem = memo(function MessageItem(props: MessageItemProps) {
  return (
    <ErrorBoundary
      fallback={() => (
        <div className="my-1 flex items-center gap-2 rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
          <AlertTriangle size={13} className="shrink-0 text-[var(--color-warning)]" />
          <span>该消息渲染失败（id: {props.message.id}），其余消息不受影响</span>
        </div>
      )}
    >
      <MessageItemInner {...props} />
    </ErrorBoundary>
  );
});
MessageItem.displayName = "MessageItem";

/** 用户长消息折叠阈值（确定性判定，纯字符串统计）：超过任一即默认折叠为 8 行预览。 */
const USER_MSG_LONG_CHARS = 600;
const USER_MSG_LONG_LINES = 12;

/** 用户消息文本渲染：长消息（粘贴日志/文章等）默认 line-clamp 折叠，避免占满整屏；
 *  「展开全部/收起」就地切换。阈值纯内容判定无布局测量，同内容渲染结果确定。 */
function UserMessageText({ content, leading }: { content: string; leading?: React.ReactNode }) {
  const isLong = content.length > USER_MSG_LONG_CHARS || content.split("\n").length > USER_MSG_LONG_LINES;
  const [expanded, setExpanded] = useState(false);
  if (!isLong) {
    return (
      <div className="whitespace-pre-wrap break-words text-[var(--color-text-primary)] text-[length:var(--chat-font-size)] [font-family:var(--chat-font-family)]">
        {leading}
        <InlineTokenRenderer content={content} />
      </div>
    );
  }
  return (
    <div>
      <div
        className={`whitespace-pre-wrap break-words text-[var(--color-text-primary)] text-[length:var(--chat-font-size)] [font-family:var(--chat-font-family)] ${
          expanded ? "" : "line-clamp-8"
        }`}
      >
        {leading}
        <InlineTokenRenderer content={content} />
      </div>
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}
        className="mt-1 flex items-center gap-0.5 text-12 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-secondary)]"
      >
        {expanded ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
        <span>{expanded ? "收起" : "展开全部"}</span>
      </button>
    </div>
  );
}

/** 思考过程折叠块：memo —— 长过程段数百个思考块中，未变 thinking 字符串
 *  （阶段 1 身份稳定化后引用稳定）浅比较即 bail，markdown 不再重复解析。 */
export const ThinkingBlock = memo(function ThinkingBlock({ thinking, streaming }: { thinking: string; streaming?: boolean }) {
  // 用户手动覆盖态：null = 未干预（流式期间自动展开，结束后折叠）；
  // 一旦用户点击即定格选择，流式状态变化不再重置用户选择。
  const [userOverride, setUserOverride] = useState<boolean | null>(null);
  const isOpen = userOverride ?? Boolean(streaming);
  return (
    <div className="mb-2">
      <button
        type="button"
        onClick={() => setUserOverride(!isOpen)}
        className="flex items-center gap-1 text-12 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-secondary)] transition-colors"
      >
        <Brain size={14} />
        <span className="font-medium">思考过程</span>
      </button>
      <Collapse open={isOpen}>
        {/* 思考过程按 Markdown 渲染：模型在 thinking 里同样输出 `**粗体**` / `- 列表` /
            伪标题，纯文本渲染会让标记原样漏出（截图中的 `**Official side:**`）。
            `.thinking-prose` 用 pre-wrap 复原段内软换行，保持原始分行节奏。 */}
        <div className="mt-1 rounded-sm bg-[var(--color-bg-input)] px-3 py-2">
          <Markdown content={thinking} className="thinking-prose" />
        </div>
      </Collapse>
    </div>
  );
});
ThinkingBlock.displayName = "ThinkingBlock";

/** 居中横向分隔线（两端细线 + 居中短文案），供系统通知与压缩卡片共用。 */
function NoticeDivider({ label }: { label: string }) {
  return (
    <div className="flex w-full items-center gap-2 text-12 text-[var(--color-text-tertiary)]">
      <span className="h-px flex-1 bg-[var(--color-border-default)]" />
      <span className="shrink-0 px-1">{label}</span>
      <span className="h-px flex-1 bg-[var(--color-border-default)]" />
    </div>
  );
}

/** 「任务已手动终止」折叠标记行（notice kind=interrupted）：轮尾轻量行，
 *  点击展开补充说明（已生成内容保留 / 未完成部分不自动继续）。 */
function InterruptedMarker() {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="flex flex-col items-center py-1">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}
        className="flex items-center gap-1.5 rounded-sm px-2 py-0.5 text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
      >
        <CircleMinus size={12} className="shrink-0" />
        <span>任务已手动终止</span>
        {expanded ? <ChevronUp size={11} className="shrink-0" /> : <ChevronDown size={11} className="shrink-0" />}
      </button>
      <Collapse open={expanded}>
        <div className="px-8 pt-0.5 text-center text-11 leading-4 text-[var(--color-text-tertiary)]">
          你手动停止了本轮任务，已生成的内容已保留；未完成的部分不会自动继续。
        </div>
      </Collapse>
    </div>
  );
}
