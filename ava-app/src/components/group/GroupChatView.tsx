// 同事群聊视图（跨实例群聊；每个 Ava 实例是群成员，square 为聊天服务端）。
import { useEffect, useMemo, useRef, useState } from "react";
import {
  Users,
  Loader2,
  Send,
  LogOut,
  Trash2,
  Check,
  X,
  Paperclip,
  FileText,
  Image as ImageIcon,
} from "lucide-react";
import { useAppViewStore } from "../../store/appViewStore";
import { canvasScopeGroup, useCanvasStore } from "../../store/canvasStore";
import { useGroupStore } from "../../store/groupStore";
import { useToastStore } from "../../store/toastStore";
import { groupsApi } from "../../api/groups";
import { CanvasView } from "../canvas/CanvasView";
import { Modal } from "../common/Modal";
import { Markdown } from "../common/Markdown";
import { Tooltip } from "../common/Tooltip";
import { GROUP_PANEL_ARTIFACT_ID, ensureGroupWorkspace, openGroupPanelTab } from "./GroupPanelArtifact";
import { FileMessageCard, FILE_MSG_REGEX } from "./FileMessageCard";
import { formatSize } from "./filePreview";
import { ContentEditableMentionInput, type MentionNode } from "../chat/input/ContentEditableMentionInput";
import { MentionOverlay } from "../chat/input/MentionOverlay";
import { useMention } from "../../hooks/useMention";
import type { SuggestionItem } from "../chat/input/SuggestionMenu";
import { extractMentions, MENTION_REGEX } from "../../utils/mentionConstants";
import type { GroupAttachment, GroupMessage, GroupPolicy } from "../../types/group";
import { toneClass, type IconTone } from "../../constants/iconTones";

const POLICY_OPTIONS: { value: GroupPolicy; label: string }[] = [
  { value: "mention_only", label: "被提及回复" },
  { value: "smart", label: "智能判断" },
  { value: "mute", label: "免打扰" },
];

/** RFC3339 → 友好时间（今日 HH:mm，否则 MM-dd HH:mm）。 */
function formatTime(rfc3339: string): string {
  const date = new Date(rfc3339);
  if (Number.isNaN(date.getTime())) return "";
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  const hm = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  if (sameDay) return hm;
  return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")} ${hm}`;
}

/** 同一自然日判定（消息分组 / 日期分隔线共用）。 */
function isSameDay(a: string, b: string): boolean {
  const da = new Date(a);
  const db = new Date(b);
  if (Number.isNaN(da.getTime()) || Number.isNaN(db.getTime())) return false;
  return (
    da.getFullYear() === db.getFullYear() &&
    da.getMonth() === db.getMonth() &&
    da.getDate() === db.getDate()
  );
}

/** RFC3339 → 日期分隔线标签（今天 / 昨天 / M月D日，跨年带年份）。 */
function dayLabel(rfc3339: string): string {
  const date = new Date(rfc3339);
  if (Number.isNaN(date.getTime())) return "";
  const startOf = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const diffDays = Math.round((startOf(new Date()) - startOf(date)) / 86_400_000);
  if (diffDays === 0) return "今天";
  if (diffDays === 1) return "昨天";
  const year = date.getFullYear() !== new Date().getFullYear() ? `${date.getFullYear()}年` : "";
  return `${year}${date.getMonth() + 1}月${date.getDate()}日`;
}

/** 发送者 → 语义色调（7 色 hash，稳定复现；对齐 iconTones 的飞书式克制多彩约定）。 */
const SENDER_TONES: IconTone[] = ["blue", "green", "amber", "cyan", "violet", "orange", "rose"];
function senderTone(senderId: string): IconTone {
  let hash = 0;
  for (let i = 0; i < senderId.length; i++) hash = (hash * 31 + senderId.charCodeAt(i)) >>> 0;
  return SENDER_TONES[hash % SENDER_TONES.length];
}

/** 连续消息判定窗口：同一发送者在该间隔内 consecutive 发言合并为一组（主流 IM 分组体验）。 */
const GROUPING_WINDOW_MS = 5 * 60_000;

/** 消息流渲染项：日期分隔线或消息（grouped = 接续上一条，隐藏头像与昵称行）。 */
type RenderItem =
  | { kind: "date"; key: string; label: string }
  | { kind: "message"; key: string; message: GroupMessage; grouped: boolean };

/** 输入区待发送附件（选取后先挂 chips，发送时统一上传群资源区）。 */
interface PendingAttachment {
  id: string;
  name: string;
  size: number;
  isImage: boolean;
  file: globalThis.File;
}

/** 群面板开关（对齐团队面板）：面板在前台时收起 Canvas，其余情况打开/切到该标签。 */
function toggleGroupPanel(): void {
  const canvas = useCanvasStore.getState();
  if (canvas.isOpen && canvas.activeArtifactId === GROUP_PANEL_ARTIFACT_ID) {
    canvas.setIsOpen(false);
    return;
  }
  openGroupPanelTab();
}

export function GroupChatView() {
  const selectedGroupId = useAppViewStore((s) => s.selectedGroupId);
  const groups = useGroupStore((s) => s.groups);
  const messages = useGroupStore((s) => s.messages);
  const currentGroupId = useGroupStore((s) => s.currentGroupId);
  const openGroup = useGroupStore((s) => s.openGroup);
  const send = useGroupStore((s) => s.send);
  const accept = useGroupStore((s) => s.accept);
  const decline = useGroupStore((s) => s.decline);
  const leave = useGroupStore((s) => s.leave);
  const dissolve = useGroupStore((s) => s.dissolve);
  const setPolicy = useGroupStore((s) => s.setPolicy);
  const loadFiles = useGroupStore((s) => s.loadFiles);

  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  /** 群资源 Canvas 面板宽度（独立于主界面对话视图的 canvasWidth）。 */
  const [canvasWidth, setCanvasWidth] = useState(520);
  /** 群资源 Canvas：各群自成作用域（Canvas 按视图彻底隔离，评审 S1）；
      本地仅缓存群资源镜像工作区路径（进入群聊时经后端同步一次，模块级缓存复用）。 */
  const [groupWsPath, setGroupWsPath] = useState<string | null>(null);
  const [confirmAction, setConfirmAction] = useState<"leave" | "dissolve" | null>(null);
  /** 待发送附件 chips（发送时上传群资源区并随消息分享）。 */
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const fileInputRef = useRef<HTMLInputElement>(null);
  /** mention 编辑器插入方法（由 ContentEditableMentionInput 注册）。 */
  const insertMentionRef = useRef<((node: MentionNode, range?: { start: number; end: number }) => void) | null>(null);

  const group = useMemo(
    () => groups.find((g) => g.id === selectedGroupId) ?? null,
    [groups, selectedGroupId],
  );
  /** 邀请人显示名：从成员镜像解析群主显示名，解析失败回退原始 id（UX D4）。 */
  const inviterName = useMemo(() => {
    if (!group) return "";
    return group.members.find((m) => m.peer_id === group.owner_id)?.name || group.owner_id;
  }, [group]);
  /** 本群作用域与开合态：作用域未切换到位时按关闭处理，避免闪现其它视图的 Canvas。 */
  const groupScope = group ? canvasScopeGroup(group.id) : null;
  const isCanvasOpen = useCanvasStore((s) => !!groupScope && s.scope === groupScope && s.isOpen);
  /** 群面板标签是否在当前群 Canvas 前台（顶栏开关高亮依据）。 */
  const isGroupPanelActive = useCanvasStore(
    (s) => !!groupScope && s.scope === groupScope && s.isOpen && s.activeArtifactId === GROUP_PANEL_ARTIFACT_ID,
  );
  // 切换到本群作用域：群资源 Canvas 的标签集合与开合态只属于本群。
  // 进入群聊默认不打开 Canvas（群面板经顶栏 Users 按钮按需打开）；离开时清理面板标签。
  useEffect(() => {
    if (groupScope) {
      useCanvasStore.getState().setScope(groupScope);
    }
    return () => {
      useCanvasStore.getState().closeArtifact(GROUP_PANEL_ARTIFACT_ID);
    };
  }, [groupScope]);
  // 进入本群后同步群资源镜像路径（CanvasView 渲染文件树需要；模块级缓存，整个会话只同步一次）。
  // 受邀未接受（Invited）时后端拒绝群资源访问，预拉只会产生 400 噪音 toast（UX D5）；
  // 接受邀请后成员状态变更带动 group 引用更新，本 effect 会重跑并正常拉取。
  useEffect(() => {
    if (!group || group.my_status !== "Joined" || groupWsPath) return;
    let cancelled = false;
    ensureGroupWorkspace(group.id)
      .then((path) => {
        if (!cancelled) setGroupWsPath(path);
      })
      .catch((err) => {
        if (!cancelled) useToastStore.getState().addToast("error", "群资源工作区加载失败", String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [group, groupWsPath]);
  const myId = group?.members.find((m) => m.is_self)?.peer_id ?? "";
  /** 裸 @ 成员名高亮正则（成员名变更随 group 重算）。 */
  const plainMentionRegex = useMemo(
    () => plainMentionRegexFor((group?.members ?? []).map((m) => m.name || m.peer_id)),
    [group],
  );
  const respondingMap = useGroupStore((s) => s.respondingAgents);
  const responding = useMemo(
    () => (group ? respondingMap[group.id] ?? [] : []),
    [respondingMap, group],
  );

  // 消息流渲染项：跨天插入日期分隔线；同一发送者 5 分钟内的连续发言合并分组
  // （后续消息隐藏头像与昵称行，悬停气泡侧显示时间——Telegram/Slack 式分组体验）。
  const renderItems = useMemo<RenderItem[]>(() => {
    const items: RenderItem[] = [];
    let prev: GroupMessage | null = null;
    for (const m of messages) {
      const isSystem = m.kind === "system" || m.sender_role === "system";
      if (!prev || !isSameDay(prev.timestamp, m.timestamp)) {
        items.push({ kind: "date", key: `date-${m.id}`, label: dayLabel(m.timestamp) });
      }
      const prevIsChat =
        prev !== null && prev.kind !== "system" && prev.sender_role !== "system";
      const grouped =
        prevIsChat &&
        !isSystem &&
        prev!.sender_id === m.sender_id &&
        prev!.sender_role === m.sender_role &&
        isSameDay(prev!.timestamp, m.timestamp) &&
        new Date(m.timestamp).getTime() - new Date(prev!.timestamp).getTime() < GROUPING_WINDOW_MS;
      items.push({ kind: "message", key: m.id, message: m, grouped });
      prev = m;
    }
    return items;
  }, [messages]);

  // @ 候选 = 全部群成员（含自己：@ 本实例即唤起自己的智能体）。
  const memberItems = useMemo<SuggestionItem[]>(
    () =>
      (group?.members ?? []).map((m) => ({
        id: m.peer_id,
        name: m.name || m.peer_id,
        subtitle: m.is_self ? "我" : m.status === "Invited" ? "待接受邀请" : undefined,
        type: "agent" as const,
      })),
    [group?.members],
  );

  // 群聊仅启用 @ 成员候选（# 技能 / / 命令不适用）。
  const mention = useMention({ agents: memberItems, skills: [] });

  // 选中成员：插入 @Name(agent_id=peer_id) token（渲染为 pill，发送时解析为 mentions）。
  mention.setOnSelect((item, range) => {
    insertMentionRef.current?.(
      { type: "mention", id: item.id, name: item.name, mentionType: "agent_id" },
      range,
    );
  });

  const scrollRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages, selectedGroupId, responding.length]);

  // 选中群与已加载群不一致时自动加载消息（侧边栏/事件入口均经此自愈）。
  useEffect(() => {
    if (selectedGroupId && selectedGroupId !== currentGroupId) {
      void openGroup(selectedGroupId);
    }
  }, [selectedGroupId, currentGroupId, openGroup]);

  // 切换群时清空草稿与待发附件（草稿不跨群保留）。
  useEffect(() => {
    setDraft("");
    setAttachments([]);
  }, [selectedGroupId]);

  const handleSend = async () => {
    const content = draft.trim();
    if (sending) return;
    if (!content && attachments.length === 0) return;
    const pending = attachments;
    setDraft("");
    setAttachments([]);
    setSending(true);
    try {
      // 附件：先统一上传群资源区，收集元数据随**单条**消息发送（多模态链路，
      // 对端渲染文件卡/图片缩略图，智能体侧经附件行进入读图/读文件上下文）。
      const metas: GroupAttachment[] = [];
      for (const a of pending) {
        try {
          const { file } = await groupsApi.uploadFile(group!.id, a.file);
          metas.push({ path: file.path, name: a.name, size: a.size, kind: a.isImage ? "image" : "file" });
        } catch (err) {
          useToastStore.getState().addToast("error", `附件上传失败：${a.name}`, String(err));
        }
      }
      if (metas.length > 0) void loadFiles(group!.id);
      // 纯附件发送时以首附件 `[文件]` 行兜底正文（后端要求非空；接收端按
      // attachments 渲染卡片，正文行不重复出卡，兼容旧版本对端）。
      const body = content || (metas[0] ? `[文件] ${metas[0].name} (${formatSize(metas[0].size)})` : "");
      if (!body) return;
      // @Name(agent_id=peer_id) token → mentions（peer_id 列表，用于唤醒对方智能体）。
      const mentions = extractMentions(body)
        .filter((m) => m.type === "agent_id")
        .map((m) => m.id);
      await send(body, mentions, metas.length > 0 ? metas : undefined);
    } finally {
      setSending(false);
    }
  };

  /** 选取本地文件挂为附件 chips（发送时统一上传）。 */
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
      void handleSend();
    }
  };

  // 未选中群聊时不渲染占位页（侧边栏选择群聊后直接进入会话）。
  if (!selectedGroupId || !group || currentGroupId !== selectedGroupId) {
    return null;
  }

  const joined = group.my_status === "Joined";

  return (
    <div className="flex h-full overflow-hidden bg-[var(--color-bg-app)] theme-transition">
      {/* 主列：顶栏 + 邀请横幅 + 消息流 + 输入区 */}
      <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
      {/* 顶栏 */}
      <div className="flex shrink-0 items-center gap-3 border-b border-[var(--color-border-subtle)] px-4 py-2.5">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="truncate text-15 font-semibold text-[var(--color-text-primary)]">
              {group.name}
            </span>
            <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">
              {group.members.length} 位成员
            </span>
          </div>
        </div>

        {/* 回复策略 */}
        <Tooltip content="智能体回复策略" side="top" wrapperClassName="inline-flex shrink-0">
          <select
            value={group.policy}
            onChange={(e) => void setPolicy(group.id, e.target.value)}
            aria-label="智能体回复策略"
            className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-2 py-1 text-xs text-[var(--color-text-secondary)] focus:outline-none"
          >
            {POLICY_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </select>
        </Tooltip>

        <Tooltip content="群面板（成员与文件）" side="top">
          <button
            onClick={toggleGroupPanel}
            aria-label="群面板（成员与文件）"
            className={`rounded-sm p-1 transition-colors hover:bg-[var(--color-bg-hover)] ${
              isGroupPanelActive
                ? "text-[var(--color-accent)]"
                : "text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            <Users size={16} />
          </button>
        </Tooltip>
        {joined && group.my_role !== "owner" && (
          <Tooltip content="退出群聊" side="top">
            <button
              onClick={() => setConfirmAction("leave")}
              aria-label="退出群聊"
              className="rounded-sm p-1 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
            >
              <LogOut size={16} />
            </button>
          </Tooltip>
        )}
        {joined && group.my_role === "owner" && (
          <Tooltip content="解散群聊" side="top">
            <button
              onClick={() => setConfirmAction("dissolve")}
              aria-label="解散群聊"
              className="rounded-sm p-1 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
            >
              <Trash2 size={16} />
            </button>
          </Tooltip>
        )}
      </div>

      {/* 邀请横幅 */}
      {!joined && (
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--color-border-subtle)] bg-[var(--color-accent-subtle)] px-4 py-2.5">
          <span className="text-xs text-[var(--color-text-secondary)]">
            「{inviterName}」邀请你加入本群
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button
              onClick={() => void accept(group.id)}
              className="inline-flex items-center gap-1 rounded-sm bg-[var(--color-accent)] px-3 py-1 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <Check size={13} /> 接受
            </button>
            <button
              onClick={() => void decline(group.id)}
              className="inline-flex items-center gap-1 rounded-sm border border-[var(--color-border-default)] px-3 py-1 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]"
            >
              <X size={13} /> 拒绝
            </button>
          </div>
        </div>
      )}

      {/* 消息流 */}
      <div ref={scrollRef} className="flex-1 overflow-y-auto custom-scrollbar px-4 py-3">
        {messages.length === 0 && responding.length === 0 ? (
          <div className="flex h-full items-center justify-center text-xs text-[var(--color-text-tertiary)]">
            暂无消息，发送第一条消息开启讨论
          </div>
        ) : (
          <div className="space-y-3">
            {renderItems.map((item) =>
              item.kind === "date" ? (
                /* 日期分隔线：细线夹居中日期（主流 IM 标配） */
                <div key={item.key} className="flex items-center gap-3 py-0.5">
                  <span className="h-px flex-1 bg-[var(--color-border-subtle)]" />
                  <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">{item.label}</span>
                  <span className="h-px flex-1 bg-[var(--color-border-subtle)]" />
                </div>
              ) : (
                <MessageRow
                  key={item.key}
                  message={item.message}
                  myId={myId}
                  grouped={item.grouped}
                  plainMentionRegex={plainMentionRegex}
                />
              ),
            )}
            {/* 响应中占位：本群有智能体正在生成回复（对齐成员消息版式，动画点指示） */}
            {responding.map((a) => (
              <TypingRow key={`typing-${a.agentId}`} name={a.agentName} tone={senderTone(a.agentId)} />
            ))}
          </div>
        )}
      </div>

      {/* 输入区（对齐主界面：omnibox 内附件行 + 底部工具栏，附件按钮在输入底部左侧） */}
      {joined ? (
        <div className="shrink-0 border-t border-[var(--color-border-subtle)] px-4 py-3">
          <div className="omnibox omnibox-plain">
            {/* 待发送附件 chips（对齐主界面：置于 omnibox 内部顶部） */}
            {attachments.length > 0 && (
              <div className="flex flex-wrap items-center gap-2 px-3 pt-2.5">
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
                value={draft}
                onChange={setDraft}
                onQuery={mention.handleQueryChange}
                onKeyDown={handleKeyDown}
                insertMentionRef={insertMentionRef}
                placeholder="输入消息，@ 提及成员，Enter 发送，Shift+Enter 换行"
              />
            </div>
            {mention.query?.trigger === "@" && (
              <MentionOverlay
                trigger="@"
                title="提及群成员"
                items={mention.items}
                selectedIndex={mention.selectedIndex}
                onSelect={mention.select}
                onHover={mention.setSelectedIndex}
              />
            )}
            {/* 底部工具栏（对齐主界面）：左侧附件按钮 + 右侧发送按钮 */}
            <div className="input-bottom-toolbar">
              <div className="input-toolbar">
                <Tooltip content="添加附件" side="top">
                  <button
                    className="input-tool-btn"
                    aria-label="添加附件"
                    onClick={() => fileInputRef.current?.click()}
                    disabled={sending}
                  >
                    <Paperclip size={16} />
                  </button>
                </Tooltip>
              </div>
              <Tooltip content="发送" side="top" wrapperClassName="inline-flex shrink-0">
                <button
                  onClick={() => void handleSend()}
                  disabled={sending || (!draft.trim() && attachments.length === 0)}
                  aria-label="发送"
                  className={`input-send-btn ${
                    !sending && (draft.trim().length > 0 || attachments.length > 0) ? "input-send-btn-ready" : ""
                  }`}
                >
                  {sending ? (
                    <Loader2 size={16} className="animate-spin" />
                  ) : (
                    <Send size={16} />
                  )}
                </button>
              </Tooltip>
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
      ) : (
        <div className="shrink-0 border-t border-[var(--color-border-subtle)] px-4 py-3 text-center text-xs text-[var(--color-text-tertiary)]">
          接受邀请后即可参与群聊
        </div>
      )}
      </div>

      {/* 群资源 Canvas：workspace_path 指向群资源本地镜像（对齐智能体团队用法，
          复用通用文件树/编辑器；群面板（成员/文件）为其常驻标签页；
          路径未就绪（首次同步中）时不渲染） */}
      {isCanvasOpen && groupWsPath && (
        <CanvasView
          workspacePath={groupWsPath}
          width={canvasWidth}
          setWidth={setCanvasWidth}
          showHomeTools={false}
        />
      )}

      {/* 退出/解散确认（前端 Modal） */}
      <Modal
        isOpen={confirmAction !== null}
        onClose={() => setConfirmAction(null)}
        type="confirm"
        title={confirmAction === "dissolve" ? "解散群聊" : "退出群聊"}
        message={
          confirmAction === "dissolve"
            ? `确定解散「${group.name}」？所有成员将无法继续收发消息。`
            : `确定退出「${group.name}」？退出后需重新被邀请才能加入。`
        }
        confirmText={confirmAction === "dissolve" ? "解散" : "退出"}
        isLoading={false}
        onConfirm={() => {
          const action = confirmAction;
          setConfirmAction(null);
          if (action === "dissolve") void dissolve(group.id);
          if (action === "leave") void leave(group.id);
        }}
      />
    </div>
  );
}

/** 响应中占位行：智能体正在生成回复（头像 + 角色名 + 动画点气泡，对齐成员消息版式）。 */
function TypingRow({ name, tone }: { name: string; tone: IconTone }) {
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
function MessageRow({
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

/** 群文件引用路径匹配：正文中的裸路径 `groups/g-<gid>/<文件名>`（群资源区引用），
 *  渲染为可点击文件 chip（点击下载）；gid 段限定 `g-` 前缀避免误伤普通文本。 */
const GROUP_PATH_REGEX = /groups\/g-[0-9a-f][0-9a-f-]*\/[^\s`'"<>）)】，。；！？]+/gu;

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

/** 正则元字符转义（动态成员名拼接用）。 */
function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** 裸 @ 成员名匹配正则：无 agent_id token 的 @名字（智能体回复/REST 直发）按成员名高亮。
 *  名字含空格时同时生成去空格变体（「Ava 主实例」↔「Ava主实例」）；长名优先，避免短名前缀遮蔽长名。 */
function plainMentionRegexFor(names: string[]): RegExp | null {
  const variants = new Set<string>();
  for (const name of names) {
    const trimmed = name.trim();
    if (trimmed) variants.add(trimmed);
    const collapsed = trimmed.replace(/\s+/g, "");
    if (collapsed) variants.add(collapsed);
  }
  if (variants.size === 0) return null;
  const alts = [...variants].sort((a, b) => b.length - a.length).map(escapeRegExp);
  return new RegExp(`(?<![\\w@])@(${alts.join("|")})`, "gu");
}

/** 文本段：自己的消息纯文本（气泡容器已含 pre-wrap），其余经 Markdown 组件渲染。 */
function TextSegment({ content, mine }: { content: string; mine: boolean }) {
  if (mine) return <>{content}</>;
  return <Markdown content={content} />;
}
