import { useRef, useMemo, useState } from "react";
import { useChatScrollFollow } from "../../hooks/useChatScrollFollow";
import { RotateCcw, MessageSquare, ChevronDown, Loader2, Send, X, MessagesSquare, Activity, Search, Paperclip, FileText, Image as ImageIcon } from "lucide-react";
import { MessageItem } from "../chat/MessageItem";
import { Tooltip } from "../common/Tooltip";
import { TurnGroup } from "../chat/worklog/TurnGroup";
import { groupTurns } from "../chat/worklog/util";
import { useToastStore } from "../../store/toastStore";
import { filesApi } from "../../api/files";
import {
  ContentEditableMentionInput,
  type MentionNode,
} from "../chat/input/ContentEditableMentionInput";
import { MentionOverlay } from "../chat/input/MentionOverlay";
import type { SuggestionItem } from "../chat/input/SuggestionMenu";
import { useMention } from "../../hooks/useMention";
import type { Message } from "../../types/chat";
import type { AgentTeamAgentConfig } from "../../types/agentTeam";
import type { TeamChatView } from "../../store/agentTeamStore";

/** 消息文本中的 mention token（与后端 parse_mentions 对齐的原子形态）。 */
const MENTION_TEXT_REGEX = /@([^(\s]+)\(agent_id=[^)]+\)/;

/** 把文本中的 `@Name(agent_id=ID)` token 渲染为只读 mention pill（消息流展示用）。 */
function renderMentionText(text: string) {
  return text.split(/(@[^(\s]+\(agent_id=[^)]+\))/g).map((part, i) => {
    const m = part.match(MENTION_TEXT_REGEX);
    return m ? (
      <span
        key={i}
        className="mx-0.5 rounded bg-[var(--color-accent-subtle)] px-1 py-0.5 text-12 font-medium text-[var(--color-accent)]"
      >
        @{m[1]}
      </span>
    ) : (
      <span key={i}>{part}</span>
    );
  });
}

/** 成员角色中文标签（与 CreateAgentTeamModal AGENT_TYPES 对齐）。 */
const ROLE_LABEL: Record<AgentTeamAgentConfig["agent_type"], string> = {
  planner: "规划者",
  worker: "工作者",
  moderator: "主持者",
  participant: "参与者",
  observer: "观察者",
};

interface AgentTeamChatPanelProps {
  messages: Message[];
  isLoading: boolean;
  isRunning: boolean;
  agentConfigs: AgentTeamAgentConfig[];
  /** 当前发言成员（TeamStatus active_member / 最新成员事件），驱动「正在思考」占位。 */
  activeAgentId: string | null;
  /** 当前团队轮次（与消息 teamTurn 对齐，判定活跃成员本轮是否已产出消息）。 */
  currentTurn: number;
  focusedAgentId?: string | null;
  /** 主区视图（团队消息 / 成员执行流）。 */
  view: TeamChatView;
  onViewChange: (view: TeamChatView) => void;
  /** 退出聚焦（清除成员筛选） */
  onClearFocus: () => void;
  onRefresh: () => void;
  /** 用户消息：运行中注入干预，停止态发送任务消息（@ 谁启动谁，无 @ 全员启动） */
  onSendMessage: (text: string) => Promise<void>;
  /** 团队工作空间路径：交付卡片「打开」走 Canvas 内嵌预览的坐标（团队语境必传） */
  workspacePath?: string;
}

/** 时间轴条目：用户/系统消息独立渲染；成员消息按「成员 × 轮次」聚合为独立时间轴。 */
type TimelineEntry =
  | { type: "plain"; key: string; message: Message }
  | { type: "member"; key: string; agentId: string; name: string; messages: Message[] };

/** 团队消息视图保留的协调面 notice 类型（成员发言 / 交付 / 看板动作 / 系统提示）。
 *  这些是团队语境下的公共事实，属群聊流的一部分。 */
const TEAM_MESSAGE_NOTICE_KINDS = new Set([
  "system",
  "team_direct_message",
  "team_deliverables",
  "team_action",
]);

/** 成员执行流中剔除的协调面消息：`TeamSendMessage` 发出的公共/定向消息、看板动作
 *  （`team_action`：创建任务、更新计划等）与系统提示（`system`：团队主题、扩员通知等）
 *  都是团队语境下的公共事实，只在「团队消息」视图呈现；执行流只保留成员自身的执行过程。 */
const EXECUTION_EXCLUDED_NOTICE_KINDS = new Set(["team_direct_message", "team_action", "system"]);

/**
 * 团队消息视图过滤：只保留**对外发言与协调事件**，剔除成员个人执行过程。
 *
 * 成员每轮的思考、工具调用与收尾文本属于个人执行记录（在「成员执行流」视图查看），
 * 团队消息视图只呈现成员经 `TeamSendMessage` 主动发出的公共/定向消息、交付宣告、
 * 看板动作、系统提示与用户干预——形态对齐群聊。
 */
function filterTeamMessages(messages: Message[]): Message[] {
  return messages.filter((m) => {
    if (m.role === "user") return true;
    if (m.role === "notice") {
      return TEAM_MESSAGE_NOTICE_KINDS.has(m.notice?.kind ?? "");
    }
    return false;
  });
}

/** 把团队消息流重组为时间轴条目：成员消息按 (轮次, 成员) 聚合（并行交错时保持首现顺序）。 */
function groupMemberTimeline(messages: Message[]): TimelineEntry[] {
  const entries: TimelineEntry[] = [];
  const memberIndex = new Map<string, number>();
  for (const m of messages) {
    const agentId = m.subagent?.agent_id;
    if (m.role !== "user" && agentId) {
      const key = `${m.teamTurn ?? 0}-${agentId}`;
      const idx = memberIndex.get(key);
      const entry = idx !== undefined ? entries[idx] : undefined;
      if (entry && entry.type === "member") {
        entry.messages.push(m);
      } else {
        memberIndex.set(key, entries.length);
        entries.push({
          type: "member",
          key,
          agentId,
          name: m.sender || m.subagent?.label || agentId,
          messages: [m],
        });
      }
    } else {
      entries.push({ type: "plain", key: m.id, message: m });
    }
  }
  return entries;
}

/** 团队消息视图的成员归属：notice 消息取 `subagent.agent_id`（后端投影/实时广播
 *  均携带），用户消息无归属。 */
function messageMemberId(m: Message): string | undefined {
  return m.subagent?.agent_id;
}

/** 消息的可检索文本：定向消息正文存于 JSON 载荷（`content`），此处解出正文一并检索。 */
function searchableText(m: Message): string {
  let text = m.content;
  if (m.notice?.kind === "team_direct_message") {
    try {
      const payload = JSON.parse(m.content) as {
        content?: string;
        sender_name?: string;
        target_name?: string;
      };
      text = [payload.sender_name, payload.target_name, payload.content]
        .filter(Boolean)
        .join(" ");
    } catch {
      // 载荷解析失败时退化为原文检索。
    }
  }
  return [m.sender, m.subagent?.label, text].filter(Boolean).join(" ").toLowerCase();
}

/**
 * 团队消息视图的时间轴：**按发生时间扁平排列**（不按成员分组、不按轮次拆分），
 * 形态对齐自然聊天应用——每条消息独立呈现，头像与昵称由消息自身携带。
 */
function flattenByTime(messages: Message[]): TimelineEntry[] {
  return messages.map((m) => ({ type: "plain" as const, key: m.id, message: m }));
}

/**
 * 团队聊天面板。
 *
 * 两个平级视图（顶部 Tab 切换）：
 * - **团队消息**（默认）：群聊式，只显示成员对外发言（`TeamSendMessage` 公共/定向
 *   消息）、交付宣告、看板动作、系统提示与用户干预——不显示成员个人思考与工具过程。
 * - **成员执行流**：每成员每轮的完整执行过程（思考/工具步骤/中间叙述 + 最终输出），
 *   复用主界面 TurnGroup。
 *
 * 底部输入区为主界面同款 contentEditable 输入（@ 提及成员）：运行中注入干预、
 * 停止态发送任务消息（发送即自动启动，@ 谁启动谁，无 @ 全员启动）。
 */
export function AgentTeamChatPanel({
  messages,
  isLoading,
  isRunning,
  agentConfigs,
  activeAgentId,
  currentTurn,
  focusedAgentId,
  view,
  onViewChange,
  onClearFocus,
  onRefresh,
  onSendMessage,
  workspacePath,
}: AgentTeamChatPanelProps) {
  const [inputText, setInputText] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [isSearchOpen, setIsSearchOpen] = useState(false);
  const [isSending, setIsSending] = useState(false);
  /** 待发送附件（发送时统一上传到团队工作空间 .upload/ 目录）。 */
  const [attachments, setAttachments] = useState<
    { id: string; name: string; size: number; isImage: boolean; file: File }[]
  >([]);
  const [isUploading, setIsUploading] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);
  /** mention 编辑器插入方法（由 ContentEditableMentionInput 注册）。 */
  const insertMentionRef = useRef<((node: MentionNode, range?: { start: number; end: number }) => void) | null>(null);

  const agentNameById = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of agentConfigs) map[c.agent_id] = c.agent_name;
    return map;
  }, [agentConfigs]);

  // @ 候选 = 团队成员（agent_id 即后端 member_id，mention token 与花名册精确对齐）。
  // subtitle 用角色短标签（完整 background 过长，会在候选行挤压成员名称）。
  const memberItems = useMemo<SuggestionItem[]>(
    () =>
      agentConfigs.map((c) => ({
        id: c.agent_id,
        name: c.agent_name,
        subtitle: ROLE_LABEL[c.agent_type],
        type: "agent" as const,
      })),
    [agentConfigs],
  );
  // 团队场景仅启用 @ 成员候选（# 文件 / / 命令不适用）。
  const mention = useMention({ agents: memberItems, skills: [] });
  // 选中成员：插入 @Name(agent_id=member_id) token（渲染为 pill，发送时后端解析定向）。
  mention.setOnSelect((item, range) => {
    insertMentionRef.current?.(
      { type: "mention", id: item.id, name: item.name, mentionType: "agent_id" },
      range,
    );
  });

  // 视图消息源：团队消息视图只保留对外发言与协调事件；执行流视图用全量消息，
  // 但剔除 `TeamSendMessage` 产生的消息气泡（公共/定向消息只在团队消息视图呈现，
  // 执行流只保留成员自身的执行过程）。
  const viewMessages = useMemo(() => {
    if (view === "messages") return filterTeamMessages(messages);
    return messages.filter(
      (m) => !(m.role === "notice" && EXECUTION_EXCLUDED_NOTICE_KINDS.has(m.notice?.kind ?? "")),
    );
  }, [messages, view]);

  // 滚动跟随（对标 dsh ScrollFollow）：读者上滑即停跟随，内容增长由 ResizeObserver
  // 瞬时跟随；视图/成员切换视为换会话，瞬时落到底部。
  const { scrollRef, contentRef, atBottom, jumpToBottom } = useChatScrollFollow({
    messages: viewMessages,
    sessionId: `${view}:${focusedAgentId ?? ""}`,
    pendingApprovals: 0,
  });

  // 关键词搜索结果（与成员聚焦正交叠加）：命中发送者名 / 成员名 / 正文。
  const keyword = searchQuery.trim().toLowerCase();
  const searchedMessages = useMemo(
    () => (keyword ? viewMessages.filter((m) => searchableText(m).includes(keyword)) : viewMessages),
    [viewMessages, keyword],
  );

  // 时间轴条目：团队消息视图按发生时间扁平排列（自然聊天形态）；执行流视图按
  // 「成员 × 轮次」聚合（每轮独立时间轴）。聚焦成员时仅保留该成员条目。
  const timelineEntries = useMemo(() => {
    if (view === "messages") {
      const flat = flattenByTime(searchedMessages);
      if (!focusedAgentId) return flat;
      return flat.filter(
        (e) => e.type !== "plain" || messageMemberId(e.message) === focusedAgentId,
      );
    }
    const entries = groupMemberTimeline(searchedMessages);
    if (!focusedAgentId) return entries;
    return entries.filter((e) => e.type !== "member" || e.agentId === focusedAgentId);
  }, [searchedMessages, view, focusedAgentId]);

  // 活跃成员占位：TeamStatus(active_member) 广播先于成员 run 启动与首 token，
  // 该成员本轮首条消息到达前时间轴是纯空窗（占位逻辑只覆盖已有消息组的末位轮），
  // 此处以「正在思考」占位行填补，首条消息（流式/最终）到达后自动消失。
  // 团队消息视图不展示执行过程，故不显示该占位（避免「正在思考」却无内容可看）。
  const activePlaceholder = useMemo(() => {
    if (view !== "execution") return null;
    if (!isRunning || !activeAgentId) return null;
    const hasTurnMessage = messages.some(
      (m) => m.subagent?.agent_id === activeAgentId && (m.teamTurn ?? 0) === currentTurn,
    );
    if (hasTurnMessage) return null;
    // 聚焦过滤时隐藏非聚焦成员的占位（与时间轴过滤口径一致）。
    if (focusedAgentId && focusedAgentId !== activeAgentId) return null;
    return activeAgentId;
  }, [view, isRunning, activeAgentId, messages, currentTurn, focusedAgentId]);

  const handleSend = async () => {
    const text = inputText.trim();
    // 停止态也可发送：任务消息（后端按 mention 定向自动启动）。
    if ((!text && attachments.length === 0) || isSending || isUploading) return;
    setIsSending(true);
    try {
      // 附件：先上传团队工作空间 .upload/ 目录，再把相对路径附进消息（成员经文件工具可读）。
      const uploaded: string[] = [];
      if (attachments.length > 0) {
        if (!workspacePath) {
          useToastStore.getState().addToast("error", "附件上传失败", "团队工作空间路径未就绪");
          return;
        }
        setIsUploading(true);
        try {
          for (const a of attachments) {
            const meta = await filesApi.upload(a.file, a.name, a.file.type, workspacePath);
            uploaded.push(`.upload/${meta.name}`);
          }
        } catch (err) {
          useToastStore.getState().addToast("error", "附件上传失败", String(err));
          return;
        } finally {
          setIsUploading(false);
        }
      }
      const body = uploaded.length > 0 ? `${text}\n\n附件（已上传到团队工作空间）：\n${uploaded.map((p) => `- ${p}`).join("\n")}` : text;
      await onSendMessage(body);
      setInputText("");
      setAttachments([]);
    } finally {
      setIsSending(false);
    }
  };

  /** 选取本地文件挂为附件 chips（发送时统一上传到团队工作空间 .upload/）。 */
  const handleFileChosen = (e: React.ChangeEvent<HTMLInputElement>) => {
    const picked = Array.from(e.target.files ?? []);
    e.target.value = "";
    if (picked.length === 0) return;
    setAttachments((prev) => [
      ...prev,
      ...picked.map((f, i) => ({
        id: `att-${Date.now()}-${prev.length + i}`,
        name: f.name,
        size: f.size,
        isImage: f.type.startsWith("image/"),
        file: f,
      })),
    ]);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // 先处理成员候选菜单键盘交互（↑↓/Enter/Tab/Esc）。
    if (mention.handleKeyDown(e)) return;
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      handleSend();
    }
  };

  return (
    <>
      {/* Header：视图 Tab（团队消息 / 成员执行流）+ 刷新 */}
      <div className="flex items-center justify-between px-6 h-12 bg-[var(--color-bg-sidebar)] shrink-0 theme-transition">
        <div className="flex items-center gap-1" role="tablist" aria-label="团队会话视图">
          <Tooltip content="团队消息：成员公开发言与协调事件（群聊式）" variant="multiline" side="bottom">
            <button
              type="button"
              role="tab"
              aria-selected={view === "messages"}
              onClick={() => onViewChange("messages")}
              className={`flex items-center gap-1.5 rounded-sm px-2.5 py-1.5 text-11 font-semibold transition-colors ${
                view === "messages"
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              <MessagesSquare size={13} />
              团队消息
            </button>
          </Tooltip>
          <Tooltip content="成员执行流：每成员每轮的完整思考与工具过程" variant="multiline" side="bottom">
            <button
              type="button"
              role="tab"
              aria-selected={view === "execution"}
              onClick={() => onViewChange("execution")}
              className={`flex items-center gap-1.5 rounded-sm px-2.5 py-1.5 text-11 font-semibold transition-colors ${
                view === "execution"
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              <Activity size={13} />
              成员执行流
            </button>
          </Tooltip>
        </div>
        <div className="flex items-center gap-1">
          <Tooltip content="搜索团队消息" side="bottom">
            <button
              type="button"
              onClick={() => {
                setIsSearchOpen((open) => {
                  if (open) setSearchQuery("");
                  return !open;
                });
              }}
              className={`p-1.5 rounded-sm transition-colors ${
                isSearchOpen
                  ? "text-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                  : "text-[var(--color-text-tertiary)] hover:text-[var(--color-accent)] hover:bg-[var(--color-bg-hover)]"
              }`}
              aria-label="搜索团队消息"
              aria-expanded={isSearchOpen}
            >
              <Search size={14} />
            </button>
          </Tooltip>
          <Tooltip content={isRunning ? "团队运行中，请稍后刷新" : "刷新记录"} side="bottom">
            <button
              onClick={onRefresh}
              disabled={isLoading || isRunning}
              aria-label={isRunning ? "团队运行中，请稍后刷新" : "刷新记录"}
              className={`p-1.5 rounded-sm transition-colors ${
                isRunning
                  ? "text-[var(--color-text-tertiary)] opacity-30 cursor-not-allowed"
                  : "text-[var(--color-text-tertiary)] hover:text-[var(--color-accent)] hover:bg-[var(--color-bg-hover)]"
              }`}
            >
              <RotateCcw size={14} className={isLoading ? "animate-spin" : ""} />
            </button>
          </Tooltip>
        </div>
      </div>

      {/* 搜索栏：关键词过滤（发送者 / 成员名 / 正文），与成员聚焦正交叠加 */}
      {isSearchOpen && (
        <div className="flex items-center gap-2 px-6 py-2 border-b border-[var(--color-border-default)] bg-[var(--color-bg-sidebar)] shrink-0 theme-transition">
          <Search size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          <input
            autoFocus
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                setSearchQuery("");
                setIsSearchOpen(false);
              }
            }}
            placeholder="搜索消息内容或成员"
            className="flex-1 min-w-0 bg-transparent text-12 text-[var(--color-text-primary)] placeholder:text-[var(--color-text-tertiary)] focus:outline-none"
          />
          {searchQuery && (
            <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">
              {timelineEntries.length} 条
            </span>
          )}
          <Tooltip content="关闭搜索" side="bottom" wrapperClassName="inline-flex shrink-0">
            <button
              type="button"
              onClick={() => {
                setSearchQuery("");
                setIsSearchOpen(false);
              }}
              className="p-0.5 rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
              aria-label="关闭搜索"
            >
              <X size={12} />
            </button>
          </Tooltip>
        </div>
      )}

      {/* Messages */}
      <div className="relative flex-1 min-h-0">
        {focusedAgentId && (
          <div className="flex items-center justify-between gap-3 px-6 py-2 bg-[var(--color-accent-subtle)] border-b border-[var(--color-accent-muted)]">
            <span className="text-11 font-semibold text-[var(--color-accent)]">
              聚焦成员：{agentNameById[focusedAgentId] || focusedAgentId}
              <span className="ml-2 font-normal text-[var(--color-text-tertiary)]">
                仅显示该成员的消息
              </span>
            </span>
            <Tooltip content="退出聚焦" side="bottom" wrapperClassName="inline-flex shrink-0">
              <button
                type="button"
                onClick={onClearFocus}
                className="flex items-center gap-1 rounded-sm px-1.5 py-0.5 text-11 font-semibold text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
                aria-label="退出聚焦"
              >
                <X size={12} />
                退出聚焦
              </button>
            </Tooltip>
          </div>
        )}
        <div
          ref={scrollRef}
          className="h-full overflow-y-auto px-5 lg:px-8 py-6 custom-scrollbar min-h-0 theme-transition"
        >
          {isLoading ? (
            <div className="h-full flex flex-col items-center justify-center gap-3 min-h-0">
              <Loader2 size={24} className="animate-spin text-[var(--color-accent)]" />
              <p className="text-11 text-[var(--color-text-tertiary)]">同步中...</p>
            </div>
          ) : viewMessages.length === 0 ? (
            <div className="empty-state compact h-full justify-center min-h-0">
              <div className="es-ico">
                {view === "messages" ? <MessagesSquare size={18} /> : <MessageSquare size={18} />}
              </div>
              <div className="es-title">
                {view === "messages" ? "暂无团队消息" : "暂无对话记录"}
              </div>
              <div className="es-sub">
                {view === "messages"
                  ? "成员经 TeamSendMessage 发出的公共/定向消息会显示在这里"
                  : "等待团队运行产生交互数据"}
              </div>
            </div>
          ) : timelineEntries.length === 0 ? (
            <div className="empty-state compact h-full justify-center min-h-0">
              <div className="es-ico">
                <MessageSquare size={18} />
              </div>
              <div className="es-title">
                {keyword ? "无匹配消息" : "该成员暂无消息"}
              </div>
              <div className="es-sub">
                {keyword
                  ? "换个关键词，或清除聚焦筛选后重试"
                  : "清除聚焦筛选查看全部对话"}
              </div>
            </div>
          ) : (
            <div ref={contentRef} className="max-w-[800px] mx-auto space-y-8 pb-4 min-h-0">
              {timelineEntries.map((entry) => {
                if (entry.type !== "member") {
                  // 用户消息（成员化）：与主界面对话一致的用户发言，mention token
                  // 渲染为 pill。旧数据可能带「用户干预/用户任务消息」前缀，剥离兼容。
                  if (entry.message.role === "user") {
                    const raw = entry.message.content;
                    const text = raw.replace(/^用户(任务消息|干预)[:：]\s*/, "");
                    return (
                      <div key={entry.key} className="flex gap-3">
                        <div className="w-0.5 shrink-0 rounded-full bg-[var(--color-accent)]/60" />
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="rounded bg-[var(--color-accent-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-accent)]">
                              用户
                            </span>
                            <span className="text-11 text-[var(--color-text-tertiary)]">
                              团队成员
                            </span>
                          </div>
                          <p className="mt-1.5 whitespace-pre-wrap break-words text-sm leading-relaxed text-[var(--color-text-primary)]">
                            {renderMentionText(text)}
                          </p>
                        </div>
                      </div>
                    );
                  }
                  return (
                    <MessageItem
                      key={entry.key}
                      message={entry.message}
                      isLast={false}
                      isLoading={false}
                      deliverableWorkspacePath={workspacePath}
                    />
                  );
                }
                // 成员执行流：段内按主界面语义折叠为轮次（思考/工具步骤/叙述 + 最终输出）。
                const turns = groupTurns(entry.messages);
                const memberName = agentNameById[entry.agentId] || entry.name;
                return (
                  <div key={entry.key} className="space-y-5">
                    {turns.map((turn, ti) => {
                      // 末位轮次且尚未产出回答 = 工具间隙（无 running 工具且 answer 未挂起），
                      // 保持流式展开避免瞬态折叠；回答已定格则立即折叠。
                      const streaming =
                        isRunning &&
                        (turn.answer?.pending === true ||
                          (ti === turns.length - 1 && !turn.answer) ||
                          turn.blocks.some(
                            (b) => b.kind === "tool" && b.message.toolStatus === "running",
                          ));
                      // 占位仅末位轮次：悬空历史轮（仅 user 无响应）不展示「正在思考」。
                      const showPlaceholder =
                        isRunning &&
                        ti === turns.length - 1 &&
                        turn.blocks.length === 0 &&
                        !turn.answer;
                      return (
                        <TurnGroup
                          key={turn.id}
                          turn={turn}
                          agentName={memberName}
                          streaming={streaming}
                          showPlaceholder={showPlaceholder}
                          renderAnswer={(m) => (
                            <MessageItem
                              key={m.id}
                              message={m}
                              isLast={false}
                              isLoading={isRunning && m.pending === true}
                              hideAvatar
                              deliverableWorkspacePath={workspacePath}
                            />
                          )}
                        />
                      );
                    })}
                  </div>
                );
              })}
              {/* 活跃成员首条消息到达前的空窗占位（流式/最终消息出现即消失）。 */}
              {activePlaceholder && (
                <div className="flex items-center gap-2 py-1">
                  <span className="h-2 w-2 shrink-0 rounded-full bg-[var(--color-accent)] animate-pulse" />
                  <span className="text-12 font-medium text-[var(--color-text-secondary)]">
                    {agentNameById[activePlaceholder] || activePlaceholder} 正在思考
                  </span>
                  <Loader2 size={12} className="animate-spin text-[var(--color-text-tertiary)]" />
                </div>
              )}
            </div>
          )}
        </div>

        {!atBottom && (
          <Tooltip
            content="回到底部"
            side="top"
            wrapperClassName="absolute right-5 bottom-5 inline-flex"
          >
            <button
              type="button"
              onClick={() => jumpToBottom()}
              aria-label="回到底部"
              className="flex items-center gap-1.5 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-1.5 text-11 font-semibold text-[var(--color-text-primary)] shadow-[var(--shadow-lg)] transition-colors hover:bg-[var(--color-bg-hover)]"
            >
              <ChevronDown size={13} />
              <span>最新消息</span>
            </button>
          </Tooltip>
        )}
      </div>

      {/* Input: 用户消息（运行中干预注入 / 停止态任务消息自动启动），主界面同款 omnibox */}
      <div className="shrink-0 border-t border-[var(--color-border-subtle)] px-5 py-3 theme-transition">
        <div className="mx-auto max-w-[800px]">
          {/* omnibox 无彩虹变体（大圆角/面板底，聚焦浅蓝细边框） */}
          <div className="omnibox omnibox-plain">
            {/* 待发送附件 chips（对齐主界面：置于 omnibox 内部顶部） */}
            {attachments.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5 px-3 pt-2.5">
                {attachments.map((a) => (
                  <div
                    key={a.id}
                    className="inline-flex max-w-[240px] items-center gap-2 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-2.5 py-1.5"
                  >
                    {a.isImage ? (
                      <ImageIcon size={14} className="shrink-0 text-[var(--color-accent)]" />
                    ) : (
                      <FileText size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                    )}
                    <span className="min-w-0 flex-1 truncate text-xs text-[var(--color-text-primary)]">{a.name}</span>
                    <Tooltip content="移除附件" side="top" wrapperClassName="inline-flex shrink-0">
                      <button
                        onClick={() => setAttachments((prev) => prev.filter((x) => x.id !== a.id))}
                        className="rounded-full p-0.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
                        aria-label="移除附件"
                      >
                        <X size={12} />
                      </button>
                    </Tooltip>
                  </div>
                ))}
              </div>
            )}
            <div className="input-main-row">
              <ContentEditableMentionInput
                value={inputText}
                onChange={setInputText}
                onQuery={mention.handleQueryChange}
                onKeyDown={handleKeyDown}
                insertMentionRef={insertMentionRef}
                placeholder={
                  isRunning
                    ? "以团队身份注入干预消息，@ 可引导成员回应（Enter 发送，Shift+Enter 换行）…"
                    : "发送任务消息自动启动团队：@谁就启动谁，多个 @ 启动多个，无 @ 全员启动"
                }
              />
            </div>
            {mention.query?.trigger === "@" && (
              <MentionOverlay
                trigger="@"
                title="提及团队成员"
                items={mention.items}
                selectedIndex={mention.selectedIndex}
                onSelect={mention.select}
                onHover={mention.setSelectedIndex}
              />
            )}
            {/* 底部工具栏（对齐主界面/群聊）：左侧附件按钮（落团队工作空间 .upload/）+ 右侧发送按钮 */}
            <div className="input-bottom-toolbar">
              <div className="input-toolbar">
                <Tooltip content="添加附件（上传到团队工作空间 .upload/）" side="top">
                  <button
                    type="button"
                    className="input-tool-btn"
                    aria-label="添加附件"
                    onClick={() => fileInputRef.current?.click()}
                    disabled={!workspacePath || isSending || isUploading}
                  >
                    {isUploading ? <Loader2 size={16} className="animate-spin" /> : <Paperclip size={16} />}
                  </button>
                </Tooltip>
              </div>
              <Tooltip
                content={isRunning ? "注入干预消息" : "发送任务消息（自动启动团队）"}
                side="top"
                wrapperClassName="inline-flex shrink-0"
              >
                <button
                  type="button"
                  onClick={handleSend}
                  disabled={isLoading || isSending || isUploading || (!inputText.trim() && attachments.length === 0)}
                  className={`input-send-btn ${
                    !isLoading && !isSending && !isUploading && (inputText.trim().length > 0 || attachments.length > 0)
                      ? "input-send-btn-ready"
                      : ""
                  }`}
                  aria-label={isRunning ? "注入干预消息" : "发送任务消息"}
                >
                  {isSending ? (
                    <Loader2 size={16} className="animate-spin" />
                  ) : (
                    <Send size={16} />
                  )}
                </button>
              </Tooltip>
            </div>
          </div>
        </div>
        <input
          ref={fileInputRef}
          type="file"
          multiple
          className="hidden"
          onChange={handleFileChosen}
        />
      </div>
    </>
  );
}
