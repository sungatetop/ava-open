import React, { useEffect, useMemo, useState } from "react";
import { motion } from "framer-motion";
import { SPRING_DRAG } from "../../constants/motion";
import { isImageAvatar } from "../../constants/userAvatars";
import {
  MessageSquare,
  BellRing,
  Network,
  Clock,
  Settings,
  Trash2,
  Archive,
  Edit2,
  Check,
  X,
  Loader2,
  Command,
  Layers,
  Pencil,
  Bot,
  LogOut,
  ChevronDown,
  ChevronRight,
  Moon,
  Sun,
  Monitor,
  User,
  Brain,
  MessageCircle,
  FolderOpen,
  MoreHorizontal,
  Plus,
  Smartphone,
  Download,
  AlertCircle,
  RotateCcw,
  LifeBuoy,
} from "lucide-react";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { HELP_DOC_URL, openExternal } from "../../constants/helpDoc";
import { SidebarLink } from "../common/SidebarLink";
import { TeamSidebarPanel } from "../team/TeamSidebarPanel";
import { ChannelQuickConnect } from "../settings/channel/ChannelQuickConnect";
import { useChannelActions } from "../settings/channel/useChannelActions";
import { useShallow } from "zustand/react/shallow";
import { useChatStore, Session } from "../../store/chatStore";
import { useAuthStore } from "../../store/authStore";
import { useToastStore } from "../../store/toastStore";
import { apiErrorMessage } from "../../api/client";
import { useAppViewStore } from "../../store/appViewStore";
import { useUpdateStore, inTauri, RELEASES_PAGE_URL } from "../../store/updateStore";
import { workspacesApi } from "../../api/workspaces";
import { Modal } from "../common/Modal";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";
import { View, SettingsTab } from "../../types/ui";
import type { ThemePreference } from "../../hooks/useTheme";
import { basename } from "../../utils/workspace";

interface SidebarProps {
  currentView: View;
  setCurrentView: (view: View) => void;
  width: number;
  setWidth: (width: number) => void;
  isCollapsed?: boolean;
  themePref: ThemePreference;
  onSetTheme: (t: ThemePreference) => void;
  /** 打开设置并定位到指定 tab（账户卡 → 个人中心等）。 */
  onOpenSettingsTab?: (tab: SettingsTab) => void;
}

/** 侧边栏每个工作空间分组每次渲染/加载的会话条数。 */
const PAGE_SIZE = 20;

/** 工作空间操作菜单项基础样式（文字颜色由各菜单项自行指定）。 */
const WS_MENU_ITEM =
  "flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors hover:bg-[var(--color-bg-hover)]";

/** 工作空间行内 hover 操作按钮样式。 */
const WS_ROW_ACTION =
  "grid h-5 w-5 place-items-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]";

/** 按定时任务折叠的会话组：同一任务（标题=任务描述）的多次运行会话。 */
interface TaskGroup {
  key: string;
  title: string;
  sessions: Session[];
}

/** 工作空间内的渲染条目：普通会话平铺，任务会话按定时任务折叠成组。 */
type WorkspaceEntry =
  | { kind: "session"; session: Session }
  | { kind: "taskGroup"; group: TaskGroup };

/** 群工作区会话判定：群聊唤起/群任务产生的会话 cwd 为 <AVA_HOME>/group-workspaces/<gid>/，
 *  归属群聊域（TEAM 群视图），不在主界面「工作空间」侧栏展示。 */
function isGroupWorkspaceSession(session: Session): boolean {
  return session.workspace_path.includes("group-workspaces");
}

function formatRelativeTime(iso: string): string {
  if (!iso) return "";
  // 后端 updated_at 为毫秒时间戳字符串（now_str/file_mtime_str），需转数字解析。
  const time = /^\d+$/.test(iso) ? Number(iso) : new Date(iso).getTime();
  if (Number.isNaN(time)) return "";
  const diff = Date.now() - time;
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (diff < minute) return "刚刚";
  if (diff < hour) return `${Math.floor(diff / minute)} 分钟前`;
  if (diff < day) return `${Math.floor(diff / hour)} 小时前`;
  if (diff < 7 * day) return `${Math.floor(diff / day)} 天前`;
  return new Date(time).toLocaleDateString();
}

/** 会话行右侧信息簇时间：今日 HH:mm / 昨天 HH:mm / 7 日内 周X / 更早 M月D日（评审 §6.3.2）。 */
function formatShortTime(iso: string): string {
  if (!iso) return "";
  const time = /^\d+$/.test(iso) ? Number(iso) : new Date(iso).getTime();
  if (Number.isNaN(time)) return "";
  const date = new Date(time);
  const hhmm = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const now = new Date();
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const day = 86_400_000;
  if (time >= todayStart) return hhmm;
  if (time >= todayStart - day) return `昨天 ${hhmm}`;
  if (time >= todayStart - 6 * day) return `周${"日一二三四五六"[date.getDay()]}`;
  return `${date.getMonth() + 1}月${date.getDate()}日`;
}

export function Sidebar({ currentView, setCurrentView, width, setWidth, isCollapsed = false, themePref, onSetTheme, onOpenSettingsTab }: SidebarProps) {
  const [isResizing, setIsResizing] = useState(false);
  // 逐项 selector 订阅：会话流式更新只改 messages，不应连带重渲染整张会话列表
  //（整存解构会让 Sidebar 在每次消息事件上重渲染）。runningSessions 每次事件都会被
  // 替换为新数组，故用 useShallow 做逐元素比较，避免无实质变化时也重渲染。
  const {
    sessions,
    workspaces,
    currentSessionId,
    createNewSession,
    switchSession,
    archiveSession,
    updateSessionTitle,
    refreshSessions,
    setCurrentWorkspace,
  } = useChatStore(
    useShallow((s) => ({
      sessions: s.sessions,
      workspaces: s.workspaces,
      currentSessionId: s.currentSessionId,
      createNewSession: s.createNewSession,
      switchSession: s.switchSession,
      archiveSession: s.archiveSession,
      updateSessionTitle: s.updateSessionTitle,
      refreshSessions: s.refreshSessions,
      setCurrentWorkspace: s.setCurrentWorkspace,
    })),
  );
  const runningSessions = useChatStore(useShallow((s) => s.runningSessions));

  const [editingSessionId, setEditingSessionId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  // 会话列表 roving tabindex：整张列表只有一个 tab 停靠点（聚焦项 → 激活会话 → 首项）。
  const [focusedSessionId, setFocusedSessionId] = useState<string | null>(null);
  const [expandedWorkspaceIds, setExpandedWorkspaceIds] = useState<Record<string, boolean>>({});
  // 定时任务组展开状态（key = workspaceId:任务标题），默认折叠。
  const [expandedTaskGroups, setExpandedTaskGroups] = useState<Record<string, boolean>>({});
  // 每个工作空间分组已渲染的会话条数（前端懒加载，避免一次性挂载全部 DOM）。
  const [visibleCounts, setVisibleCounts] = useState<Record<string, number>>({});
  const [archiveModal, setArchiveModal] = useState<{ isOpen: boolean; sessionId: string | null }>({
    isOpen: false,
    sessionId: null,
  });
  // 工作空间右键菜单状态：坐标 + 目标工作空间 id（含路径，供「打开文件夹」使用）。
  const [wsMenu, setWsMenu] = useState<{ x: number; y: number; workspaceId: string; path: string } | null>(null);
  // 移除工作空间确认弹窗。
  const [wsRemoveModal, setWsRemoveModal] = useState<{ isOpen: boolean; workspaceId: string | null; path: string }>({
    isOpen: false,
    workspaceId: null,
    path: "",
  });
  // 重命名工作空间弹窗（输入新显示名；path 供未注册工作空间先注册再改名）。
  const [wsRenameModal, setWsRenameModal] = useState<{ isOpen: boolean; workspaceId: string | null; path: string; name: string }>({
    isOpen: false,
    workspaceId: null,
    path: "",
    name: "",
  });
  // SOLO / Team 模式切换（对齐原型：固定在对话上方）
  const [mode, setMode] = useState<"solo" | "team">("solo");

  // 账号信息与登出
  const user = useAuthStore((state) => state.user);
  const logout = useAuthStore((state) => state.logout);

  const [userMenuOpen, setUserMenuOpen] = useState(false);
  // 渠道快捷连接弹窗（手机 icon 入口）
  const [channelQuickOpen, setChannelQuickOpen] = useState(false);

  // 渠道连接状态（面板「连接 IM」行的已接入数）
  const channelState = useChannelActions();
  const channelCount = channelState.channels.filter((c) => c.registered).length;

  // 软件更新入口（面板「设置」下方常驻；浏览器环境 updater 不可用，隐藏）
  const updateStatus = useUpdateStore((s) => s.status);
  const updateAvailable = useUpdateStore((s) => s.available);
  const updateManualVersion = useUpdateStore((s) => s.manualVersion);
  const updateProgress = useUpdateStore((s) => s.progress);
  const updateNeedsRestart = useUpdateStore((s) => s.needsRestart);
  const updateError = useUpdateStore((s) => s.error);
  const updateRawError = useUpdateStore((s) => s.rawError);
  const downloadAndInstall = useUpdateStore((s) => s.downloadAndInstall);
  const restartApp = useUpdateStore((s) => s.restartApp);
  const updaterVisible = inTauri();
  const updatePercent =
    updateProgress.total && updateProgress.total > 0
      ? Math.min(100, Math.round((updateProgress.downloaded / updateProgress.total) * 100))
      : 0;

  // 挂载时拉取一次渠道状态（「已接入 N」初始显示）。
  useEffect(() => {
    void channelState.refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 会话按 workspace_id 分组；组内按 updated_at 倒序；群工作区会话不进主侧栏。
  const sessionGroups = useMemo(() => {
    const groups = new Map<string, Session[]>();
    for (const session of sessions) {
      if (isGroupWorkspaceSession(session)) continue;
      const list = groups.get(session.workspace_id) ?? [];
      list.push(session);
      groups.set(session.workspace_id, list);
    }
    for (const list of groups.values()) {
      list.sort((a, b) => (a.updated_at < b.updated_at ? 1 : -1));
    }
    return groups;
  }, [sessions]);

  // 渲染条目：任务会话（session_type === "task"）按标题（任务描述）折叠成组，
  // 其余会话保持平铺；组位置取其最近一次运行在时间线中的位置，组内按时间倒序。
  const workspaceEntries = useMemo(() => {
    const map = new Map<string, WorkspaceEntry[]>();
    for (const [workspaceId, groupSessions] of sessionGroups) {
      const entries: WorkspaceEntry[] = [];
      const groups = new Map<string, TaskGroup>();
      for (const session of groupSessions) {
        if (session.session_type === "task") {
          const existing = groups.get(session.title);
          if (existing) {
            existing.sessions.push(session);
          } else {
            const group: TaskGroup = {
              key: `${workspaceId}:${session.title}`,
              title: session.title,
              sessions: [session],
            };
            groups.set(session.title, group);
            entries.push({ kind: "taskGroup", group });
          }
        } else {
          entries.push({ kind: "session", session });
        }
      }
      map.set(workspaceId, entries);
    }
    return map;
  }, [sessionGroups]);

  // 工作空间名：优先匹配 workspaces 列表；回退到 workspace_path 的最终目录名。
  // 缺省工作空间目录名 default_workspace 显示为「默认工作空间」，不暴露裸目录名
  //（注册表命中与未注册回退两条路径均覆盖）。
  const workspaceName = useMemo(() => {
    const map = new Map<string, string>();
    for (const ws of workspaces) {
      map.set(ws.id, ws.name || basename(ws.path));
    }
    const display = (raw: string) => (raw === "default_workspace" ? "默认工作空间" : raw);
    return (workspaceId: string, fallbackPath?: string) =>
      display(map.get(workspaceId) || basename(fallbackPath || "")) || "未绑定工作空间";
  }, [workspaces]);

  // 分组渲染序：有会话的分组按现有时间线顺序在前，已注册但暂无会话的分组追加在后
  //（空分组仅显示标题与新建入口）。保证「个人中心-工作目录」设置登记的空间即时可见。
  const workspaceGroupList = useMemo(() => {
    const list: { id: string; path: string; sessions: Session[] }[] = Array.from(
      sessionGroups.entries()
    ).map(([id, groupSessions]) => ({
      id,
      path: groupSessions[0]?.workspace_path ?? "",
      sessions: groupSessions,
    }));
    const seen = new Set(list.map((g) => g.id));
    for (const ws of workspaces) {
      if (!seen.has(ws.id)) list.push({ id: ws.id, path: ws.path, sessions: [] });
    }
    return list;
  }, [sessionGroups, workspaces]);

  // 当前会话所在工作空间默认展开。
  useEffect(() => {
    if (!currentSessionId) return;
    const current = sessions.find((s) => s.id === currentSessionId);
    if (current) {
      setExpandedWorkspaceIds((prev) =>
        prev[current.workspace_id] === false ? prev : { ...prev, [current.workspace_id]: true }
      );
      setVisibleCounts((prev) =>
        prev[current.workspace_id] === undefined
          ? { ...prev, [current.workspace_id]: PAGE_SIZE }
          : prev
      );
    }
  }, [currentSessionId, sessions]);

  // 当前会话属于某个定时任务组时，自动展开该组。
  useEffect(() => {
    if (!currentSessionId) return;
    const current = sessions.find((s) => s.id === currentSessionId);
    if (current?.session_type === "task") {
      const key = `${current.workspace_id}:${current.title}`;
      setExpandedTaskGroups((prev) => (prev[key] ? prev : { ...prev, [key]: true }));
    }
  }, [currentSessionId, sessions]);

  const toggleWorkspaceGroup = (workspaceId: string) => {
    setExpandedWorkspaceIds((prev) => {
      const next = !prev[workspaceId];
      // 首次展开某分组时，初始化其可见会话数为 PAGE_SIZE。
      if (next && visibleCounts[workspaceId] === undefined) {
        setVisibleCounts((vc) => ({ ...vc, [workspaceId]: PAGE_SIZE }));
      }
      return { ...prev, [workspaceId]: next };
    });
  };

  const toggleTaskGroup = (key: string) => {
    setExpandedTaskGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  /** 分组内"加载更多"：追加 PAGE_SIZE 条会话。 */
  const loadMore = (workspaceId: string) => {
    setVisibleCounts((prev) => ({
      ...prev,
      [workspaceId]: (prev[workspaceId] ?? PAGE_SIZE) + PAGE_SIZE,
    }));
  };

  const handleCreateSession = () => {
    createNewSession();
    setCurrentView("chat");
  };

  const handleSwitchSession = (id: string) => {
    switchSession(id);
    setCurrentView("chat");
  };

  const startEditing = (e: React.MouseEvent, id: string, title: string) => {
    e.stopPropagation();
    setEditingSessionId(id);
    setEditTitle(title);
  };

  const saveTitle = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    const trimmedTitle = editTitle.trim();
    const currentSession = sessions.find((s) => s.id === id);
    if (trimmedTitle && trimmedTitle !== currentSession?.title) {
      updateSessionTitle(id, trimmedTitle);
    }
    setEditingSessionId(null);
  };

  const cancelEditing = (e: React.MouseEvent) => {
    e.stopPropagation();
    setEditingSessionId(null);
  };

  const handleArchiveClick = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    setArchiveModal({ isOpen: true, sessionId: id });
  };

  const confirmArchive = () => {
    if (archiveModal.sessionId) {
      void archiveSession(archiveModal.sessionId);
    }
    setArchiveModal({ isOpen: false, sessionId: null });
  };

  /** 打开工作空间操作菜单（"..." 按钮）。 */
  const openWsMenuAt = (x: number, y: number, workspaceId: string, path: string) => {
    setWsMenu({ x, y, workspaceId, path });
  };

  /** 在该工作空间下创建新任务：切换当前工作空间后新建会话。 */
  const createTaskInWorkspace = (workspaceId: string) => {
    setWsMenu(null);
    setCurrentWorkspace(workspaceId);
    void createNewSession();
    setCurrentView("chat");
  };

  // 点击其他区域时关闭工作空间右键菜单。
  useEffect(() => {
    if (!wsMenu) return;
    const close = (e: MouseEvent) => {
      const target = e.target as HTMLElement;
      if (target.closest("[data-ws-menu]")) return;
      setWsMenu(null);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [wsMenu]);

  /** 打开工作空间所在文件夹（Tauri revealItemInDir；web 模式静默）。 */
  const openWsFolder = async (path: string) => {
    setWsMenu(null);
    if (!path) return;
    const isTauri = typeof window !== "undefined" && window.__TAURI_INTERNALS__ !== undefined;
    if (!isTauri) return;
    try {
      await revealItemInDir(path);
    } catch (err) {
      console.error("[sidebar] 打开工作空间文件夹失败:", err);
    }
  };

  /** 请求移除工作空间：校验后弹确认框。 */
  const requestRemoveWs = (workspaceId: string, path: string) => {
    setWsMenu(null);
    setWsRemoveModal({ isOpen: true, workspaceId, path });
  };

  /** 确认移除工作空间（后端归档其下会话并删除注册记录，不删磁盘文件）。 */
  const confirmRemoveWs = async () => {
    const { workspaceId } = wsRemoveModal;
    if (!workspaceId) return;
    try {
      await workspacesApi.remove(workspaceId);
      await refreshSessions();
    } catch (err) {
      console.error("[sidebar] 移除工作空间失败:", err);
    } finally {
      setWsRemoveModal({ isOpen: false, workspaceId: null, path: "" });
    }
  };

  /** 请求重命名工作空间：以当前显示名预填输入框。 */
  const requestRenameWs = (workspaceId: string, path: string) => {
    setWsMenu(null);
    setWsRenameModal({ isOpen: true, workspaceId, path, name: workspaceName(workspaceId, path) });
  };

  /** 确认重命名工作空间：仅更新注册表显示名（未注册的工作空间先注册再改名）。 */
  const confirmRenameWs = async () => {
    const { workspaceId, path, name } = wsRenameModal;
    const trimmed = name.trim();
    if (!workspaceId || !trimmed) return;
    try {
      // 缺省隔离区等未注册分组没有注册记录，先注册落库再改名。
      if (!workspaces.some((w) => w.id === workspaceId) && path) {
        await workspacesApi.create(path);
      }
      await workspacesApi.rename(workspaceId, trimmed);
      await refreshSessions();
    } catch (err) {
      console.error("[sidebar] 重命名工作空间失败:", err);
    } finally {
      setWsRenameModal({ isOpen: false, workspaceId: null, path: "", name: "" });
    }
  };

  const startResizing = React.useCallback(() => {
    setIsResizing(true);
  }, []);

  const stopResizing = React.useCallback(() => {
    setIsResizing(false);
  }, []);

  const resize = React.useCallback(
    (mouseMoveEvent: MouseEvent) => {
      if (isResizing) {
        const newWidth = mouseMoveEvent.clientX;
        if (newWidth > 220 && newWidth < 360) {
          setWidth(newWidth);
        }
      }
    },
    [isResizing, setWidth]
  );

  useEffect(() => {
    window.addEventListener("mousemove", resize);
    window.addEventListener("mouseup", stopResizing);
    return () => {
      window.removeEventListener("mousemove", resize);
      window.removeEventListener("mouseup", stopResizing);
    };
  }, [resize, stopResizing]);

  const handleModeChange = (next: "solo" | "team") => {
    // 已是当前模式时直接返回：否则 TEAM 模式下在群聊里再点 TEAM 会被踢回团队列表。
    if (next === mode) return;
    setMode(next);
    const currentView = useAppViewStore.getState().currentView;
    const setCurrentView = useAppViewStore.getState().setCurrentView;
    if (next === "team") {
      // 切到 Team 模式：若当前不在团队视图，则进入智能体团队视图（默认展示团队列表）
      if (currentView !== "agent_team") {
        setCurrentView("agent_team");
      }
    } else {
      // 切回 SOLO：若当前处于团队视图，则回到对话
      if (currentView === "agent_team") {
        setCurrentView("chat");
      }
    }
  };

  const teamMode = mode === "team";

  return (
    <aside
      /* 拖拽 resize 期间必须关掉宽度过渡，否则指针跟手会被 300ms 缓动拖成「发黏」；
         折叠/展开才走 slow + ease-out。同时只过渡 width，不做 transition-all。 */
      className={`flex flex-col p-2 z-10 relative group/sidebar bg-[var(--color-bg-sidebar)] ${
        isResizing
          ? "transition-none select-none"
          : "transition-[width] duration-[var(--duration-slow)] ease-[var(--ease-out)]"
      } ${isCollapsed ? "w-14" : ""}`}
      style={!isCollapsed ? { width: `${width}px` } : {}}
    >
      {/* 拖拽分隔条：与画布左分隔条同一形态（常驻 hairline 带 + 中段握把）。
          静止态：6px 淡带 + 居中 2×24 亮块，常驻可见（原实现静止态完全透明，
          用户找不到拖拽热区）；悬停：握把拉长到 40px 并点亮为 accent；
          拖拽中：握把保持高亮 + 淡色带，防止视觉丢失。 */}
      {!isCollapsed && (
        <div
          onMouseDown={startResizing}
          className={`group/sp absolute right-0 top-0 w-1.5 h-full cursor-col-resize z-20 transition-colors ${
            isResizing ? "bg-[var(--color-accent-subtle)]" : "bg-[var(--color-border-subtle)]"
          }`}
        >
          <span
            className={`absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 w-0.5 rounded-full transition-all duration-150 ${
              isResizing
                ? "h-10 bg-[var(--color-accent)]"
                : "h-6 bg-[var(--color-border-default)] group-hover/sp:h-10 group-hover/sp:bg-[var(--color-accent)]"
            }`}
          />
        </div>
      )}

      {/* SOLO/Team 模式切换 —— 固定在对话上方，不随滚动移动（对齐原型） */}
      {!isCollapsed && (
        <div className="flex shrink-0 items-center gap-2 px-1 pb-2 mb-1 border-b border-[var(--color-border-default)]">
          <div className="flex flex-1 rounded-md bg-[var(--color-bg-active)] p-0.5 gap-0.5">
            <button
              onClick={() => handleModeChange("solo")}
              className={`flex-1 rounded-xs py-1 text-12 font-semibold tracking-wide transition-all ${
                !teamMode
                  ? "bg-[var(--color-bg-panel)] text-[var(--color-accent)] shadow-sm"
                  : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              SOLO
            </button>
            <button
              onClick={() => handleModeChange("team")}
              className={`flex-1 rounded-xs py-1 text-12 font-semibold tracking-wide transition-all ${
                teamMode
                  ? "bg-[var(--color-bg-panel)] text-[var(--color-info)] shadow-sm"
                  : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              TEAM
            </button>
          </div>
        </div>
      )}

      {teamMode && !isCollapsed ? (
        /* ===== Team 模式：同事群聊 + 智能体团队 ===== */
        <TeamSidebarPanel />
      ) : (
        /* ===== SOLO 模式：一级导航 ===== */
        <nav className="mt-1 space-y-1 mb-3">
          <SidebarLink
            icon={<MessageSquare size={18} />}
            label={isCollapsed ? "" : "对话"}
            title="对话"
            active={currentView === "chat"}
            onClick={() => setCurrentView("chat")}
          />
          {/* 管家入口：主窗口直接进入总管家对话（与悬浮窗共享同一对话记录） */}
          <SidebarLink
            icon={<BellRing size={18} />}
            label={isCollapsed ? "" : "管家"}
            title="管家"
            active={currentView === "butler"}
            onClick={() => setCurrentView("butler")}
          />
          <SidebarLink
            icon={<Network size={18} />}
            label={isCollapsed ? "" : "智能体广场"}
            title="智能体广场"
            active={currentView === "agent_square"}
            onClick={() => setCurrentView("agent_square")}
          />
          <SidebarLink
            icon={<Layers size={18} />}
            label={isCollapsed ? "" : "智能体编排"}
            title="智能体编排"
            active={currentView === "orchestration"}
            onClick={() => setCurrentView("orchestration")}
          />
          <SidebarLink
            icon={<Clock size={18} />}
            label={isCollapsed ? "" : "自动化"}
            title="自动化"
            active={currentView === "tasks"}
            onClick={() => setCurrentView("tasks")}
          />
          <SidebarLink
            icon={<Command size={18} />}
            label={isCollapsed ? "" : "插件中心"}
            title="插件中心"
            active={currentView === "plugins"}
            onClick={() => setCurrentView("plugins")}
          />
        </nav>
      )}

      {/* 新建会话常驻在滚动区之外：会话列表滚动时按钮固定不动。 */}
      {(currentView === "chat" || currentView === "butler") && !isCollapsed && !teamMode && (
        <div className="shrink-0 px-0.5 pb-1.5">
          <Tooltip content="新建会话" side="bottom" wrapperClassName="block w-full">
            <button
              onClick={handleCreateSession}
              className="flex w-full items-center justify-start gap-2 rounded-sm bg-[var(--color-bg-panel)] px-2.5 py-1 text-14 font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
            >
              <Pencil size={16} className="text-[var(--color-text-tertiary)]" />
              <span>新建会话</span>
            </button>
          </Tooltip>
        </div>
      )}

      {/* Team 模式下内容为空：必须让出 flex-1，否则会与团队面板的滚动区平分高度。 */}
      <div className={teamMode ? "hidden" : "flex-1 overflow-x-hidden overflow-y-auto space-y-2"}>
        {/* 会话区在「会话」与「管家」视图都保留：管家视图里仍需新建会话、切换到历史
            会话（点击即切回 chat 视图）。团队模式下由团队面板接管，故排除。 */}
        {(currentView === "chat" || currentView === "butler") && !isCollapsed && !teamMode && (
          <div className="px-0.5 space-y-1.5">
            <div className="flex items-center justify-between px-2.5 pt-0.5">
              <span className="text-11 font-semibold text-[var(--color-text-tertiary)] tracking-wider">工作空间</span>
            </div>

            {/* 工作空间分组之间 8px 分隔：补回「常驻日期消失」后的纵向信息节奏（评审 §6.3.7） */}
            <div className="space-y-2">
              {workspaceGroupList.length === 0 ? (
                <div className="px-2.5 py-2 text-12 text-[var(--color-text-tertiary)]">暂无会话</div>
              ) : (
                workspaceGroupList.map(({ id: workspaceId, path: registeredPath, sessions: groupSessions }) => {
                  const expanded = expandedWorkspaceIds[workspaceId] !== false;
                  const first = groupSessions[0];
                  const label = workspaceName(workspaceId, registeredPath || first?.workspace_path);
                  const wsPath = registeredPath || first?.workspace_path || "";
                  return (
                    <div key={workspaceId} className="space-y-0.5">
                      <div className="group/ws flex w-full items-center gap-1.5 rounded-sm px-1.5 py-1 transition-colors hover:bg-[var(--color-bg-hover)]">
                        <Tooltip
                          content={expanded ? `收起「${label}」分组` : `展开「${label}」分组`}
                          variant="multiline"
                          side="bottom"
                          wrapperClassName="block min-w-0 flex-1"
                        >
                          <button
                            onClick={() => toggleWorkspaceGroup(workspaceId)}
                            aria-label={expanded ? `收起分组 ${label}` : `展开分组 ${label}`}
                            aria-expanded={expanded}
                            className="flex w-full min-w-0 items-center gap-1.5 text-left"
                          >
                            {expanded ? (
                              <ChevronDown size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
                            ) : (
                              <ChevronRight size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
                            )}
                            <span className="min-w-0 flex-1 truncate text-13 font-medium text-[var(--color-text-primary)]">
                              {label}
                            </span>
                          </button>
                        </Tooltip>
                        <div className="hidden shrink-0 items-center gap-0.5 group-hover/ws:flex">
                          <Tooltip content="创建新任务" side="bottom">
                            <button
                              onClick={() => createTaskInWorkspace(workspaceId)}
                              className={WS_ROW_ACTION}
                              aria-label="创建新任务"
                            >
                              <Plus size={13} />
                            </button>
                          </Tooltip>
                          <Tooltip content="更多操作" side="bottom">
                            <button
                              onClick={(e) => {
                                e.stopPropagation();
                                const rect = e.currentTarget.getBoundingClientRect();
                                openWsMenuAt(rect.left, rect.bottom + 4, workspaceId, wsPath);
                              }}
                              className={WS_ROW_ACTION}
                              aria-label="更多操作"
                            >
                              <MoreHorizontal size={13} />
                            </button>
                          </Tooltip>
                        </div>
                      </div>

                      {expanded && (
                        <div className="ml-3 space-y-0.5" role="listbox" aria-label={`${label} 的会话`}>
                          {(() => {
                            const entries = workspaceEntries.get(workspaceId) ?? [];
                            const visibleCount = visibleCounts[workspaceId] ?? PAGE_SIZE;
                            const shown = entries.slice(0, visibleCount);
                            // 已渲染的会话项（折叠的任务组内运行记录不参与 roving tabindex）。
                            const renderedIds: string[] = [];
                            for (const entry of shown) {
                              if (entry.kind === "session") renderedIds.push(entry.session.id);
                              else if (expandedTaskGroups[entry.group.key]) {
                                renderedIds.push(...entry.group.sessions.map((s) => s.id));
                              }
                            }
                            const tabStopId =
                              focusedSessionId && renderedIds.includes(focusedSessionId)
                                ? focusedSessionId
                                : currentSessionId && renderedIds.includes(currentSessionId)
                                  ? currentSessionId
                                  : renderedIds[0];
                            return (
                              <>
                                {entries.length === 0 && (
                                  <div className="px-2 py-1.5 text-12 text-[var(--color-text-quaternary)]">
                                    暂无会话
                                  </div>
                                )}
                                {shown.map((entry) =>
                                  entry.kind === "session" ? (
                                    <SessionItem
                                      key={entry.session.id}
                                      session={entry.session}
                                      active={currentSessionId === entry.session.id}
                                      tabStop={entry.session.id === tabStopId}
                                      running={runningSessions.includes(entry.session.id)}
                                      editing={editingSessionId === entry.session.id}
                                      editTitle={editTitle}
                                      onEditTitleChange={setEditTitle}
                                      onStartEdit={startEditing}
                                      onSaveEdit={saveTitle}
                                      onCancelEdit={cancelEditing}
                                      onDelete={handleArchiveClick}
                                      onOpen={handleSwitchSession}
                                      onTabStopChange={setFocusedSessionId}
                                    />
                                  ) : (
                                    <TaskGroupItem
                                      key={entry.group.key}
                                      group={entry.group}
                                      expanded={expandedTaskGroups[entry.group.key] === true}
                                      containsActive={entry.group.sessions.some((s) => s.id === currentSessionId)}
                                      anyRunning={entry.group.sessions.some((s) => runningSessions.includes(s.id))}
                                      onToggle={() => toggleTaskGroup(entry.group.key)}
                                    >
                                      {entry.group.sessions.map((run) => (
                                        <SessionItem
                                          key={run.id}
                                          session={run}
                                          active={currentSessionId === run.id}
                                          tabStop={run.id === tabStopId}
                                          running={runningSessions.includes(run.id)}
                                          editing={false}
                                          editTitle=""
                                          taskRun
                                          onEditTitleChange={setEditTitle}
                                          onStartEdit={startEditing}
                                          onSaveEdit={saveTitle}
                                          onCancelEdit={cancelEditing}
                                          onDelete={handleArchiveClick}
                                          onOpen={handleSwitchSession}
                                          onTabStopChange={setFocusedSessionId}
                                        />
                                      ))}
                                    </TaskGroupItem>
                                  )
                                )}
                                {entries.length > visibleCount && (
                                  <button
                                    onClick={() => loadMore(workspaceId)}
                                    className="flex w-full items-center gap-1.5 rounded-sm px-2 py-1.5 text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
                                  >
                                    <ChevronDown size={12} className="shrink-0" />
                                    加载更多（剩余 {entries.length - visibleCount} 条）
                                  </button>
                                )}
                              </>
                            );
                          })()}
                        </div>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          </div>
        )}
      </div>

      <Modal
        isOpen={archiveModal.isOpen}
        onClose={() => setArchiveModal({ isOpen: false, sessionId: null })}
        title="归档会话"
        type="warning"
        message="归档后会话将从列表中隐藏，但聊天记录会完整保留。可在 设置 → 历史归档 中恢复或彻底删除。"
        confirmText="归档"
        cancelText="取消"
        onConfirm={confirmArchive}
      />

      {/* 工作空间操作菜单：创建新任务 / 在资源管理器打开 / 删除 */}
      {wsMenu && (
        <div
          data-ws-menu
          className="fixed z-[var(--z-context-menu)] w-44 rounded-md bg-[var(--color-bg-panel)] py-1 shadow-[var(--shadow-xl)] theme-transition"
          style={{
            left: Math.max(8, Math.min(wsMenu.x, window.innerWidth - 184)),
            top: Math.min(wsMenu.y, window.innerHeight - 180),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <button className={`${WS_MENU_ITEM} text-[var(--color-text-primary)]`} onClick={() => createTaskInWorkspace(wsMenu.workspaceId)}>
            <Plus size={14} className="text-[var(--color-text-tertiary)]" />
            创建新任务
          </button>
          <button className={`${WS_MENU_ITEM} text-[var(--color-text-primary)]`} onClick={() => openWsFolder(wsMenu.path)}>
            <FolderOpen size={14} className="text-[var(--color-text-tertiary)]" />
            在资源管理器打开
          </button>
          <button
            className={`${WS_MENU_ITEM} text-[var(--color-text-primary)]`}
            onClick={() => requestRenameWs(wsMenu.workspaceId, wsMenu.path)}
          >
            <Pencil size={14} className="text-[var(--color-text-tertiary)]" />
            重命名
          </button>
          <div className="my-1 border-t border-[var(--color-border-default)]" />
          <button
            className={`${WS_MENU_ITEM} text-[var(--color-error)] hover:bg-[var(--color-error-subtle)]`}
            onClick={() => requestRemoveWs(wsMenu.workspaceId, wsMenu.path)}
          >
            <Trash2 size={14} />
            删除
          </button>
        </div>
      )}

      <Modal
        isOpen={wsRemoveModal.isOpen}
        onClose={() => setWsRemoveModal({ isOpen: false, workspaceId: null, path: "" })}
        title="删除工作空间"
        type="warning"
        message="确定要删除该工作空间吗？其会话将移入「设置 → 历史归档」，聊天记录完整保留，可随时恢复或彻底删除。"
        confirmText="删除"
        cancelText="取消"
        onConfirm={() => void confirmRemoveWs()}
      />
      {/* 重命名工作空间弹窗：输入新显示名（缺省工作空间等未注册分组会先注册再改名）。 */}
      <Modal
        isOpen={wsRenameModal.isOpen}
        onClose={() => setWsRenameModal({ isOpen: false, workspaceId: null, path: "", name: "" })}
        title="重命名工作空间"
        type="prompt"
        message="仅修改侧边栏显示名，不影响工作空间目录与已有会话。"
        confirmText="保存"
        cancelText="取消"
        onConfirm={() => void confirmRenameWs()}
      >
        <input
          value={wsRenameModal.name}
          onChange={(e) => setWsRenameModal((m) => ({ ...m, name: e.target.value }))}
          maxLength={60}
          placeholder="输入新的工作空间名称"
          className="field w-full px-3 py-2 text-13 text-[var(--color-text-primary)]"
        />
      </Modal>

      {/* 用户栏：头像 + 昵称，整体点击弹出上拉菜单；手机 icon 打开渠道快捷连接。
          Team 模式隐藏：该模式面向团队/群聊协作，账号入口让位给列表空间。 */}
      {!isCollapsed && !teamMode && (
        <div className="relative mt-2 shrink-0 border-t border-[var(--color-border-default)] px-2 pt-2">
          <div
            onClick={() => setUserMenuOpen((v) => !v)}
            className="flex w-full cursor-pointer select-none items-center gap-2 rounded-md px-1 py-1 transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <Tooltip content="用户菜单" side="top" wrapperClassName="flex min-w-0 flex-1 items-center gap-2">
              <div className="flex min-w-0 flex-1 items-center gap-2">
                {isImageAvatar(user?.avatar) ? (
                  <img
                    src={user?.avatar ?? undefined}
                    alt="用户头像"
                    className="h-8 w-8 shrink-0 rounded-full object-cover"
                  />
                ) : (
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-sm font-semibold text-[var(--color-accent)]">
                    {(user?.nickname || user?.username || "A").slice(0, 1).toUpperCase()}
                  </div>
                )}
                <div className="min-w-0 flex-1 text-left">
                  <div className="truncate text-13 font-medium text-[var(--color-text-primary)]">
                    {user?.nickname || user?.username}
                  </div>
                  <div className="truncate text-11 text-[var(--color-text-tertiary)]">
                    {user?.role === "admin" ? "管理员" : "用户"}
                    {user?.status === "disabled" ? " · 已禁用" : ""}
                  </div>
                </div>
              </div>
            </Tooltip>
            <Tooltip content="连接消息渠道" side="top">
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  setChannelQuickOpen(true);
                }}
                aria-label="连接消息渠道"
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <Smartphone size={15} />
              </button>
            </Tooltip>
          </div>

          {userMenuOpen && (
            <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setUserMenuOpen(false)} />
          )}
          <PopoverPanel
            open={userMenuOpen}
            dir="up"
            className="absolute bottom-full left-0 right-0 z-[var(--z-dropdown)] mb-2 flex max-h-[420px] flex-col overflow-hidden rounded-lg bg-[var(--color-bg-panel)] p-2.5 shadow-[var(--shadow-xl)]"
          >
            {/* 内层滚动容器：菜单项过多时在面板内滚动，避免底部被外层 overflow-hidden 裁切 */}
            <div className="min-h-0 overflow-y-auto custom-scrollbar">
              {/* 头部：头像 + 昵称 + UID */}
              <div className="flex items-center gap-3 px-1.5 pb-3 pt-1.5">
                {isImageAvatar(user?.avatar) ? (
                  <img
                    src={user?.avatar ?? undefined}
                    alt="用户头像"
                    className="h-10 w-10 shrink-0 rounded-md object-cover"
                  />
                ) : (
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-base font-semibold text-[var(--color-accent)]">
                    {(user?.nickname || user?.username || "A").slice(0, 1).toUpperCase()}
                  </div>
                )}
                <div className="min-w-0">
                  <div className="truncate text-14 font-semibold text-[var(--color-text-primary)]">
                    {user?.nickname || user?.username}
                  </div>
                  <div className="mt-0.5 truncate text-11 text-[var(--color-text-tertiary)]">
                    {user?.id ? `UID：${user.id}` : user?.username}
                  </div>
                </div>
              </div>

              {/* 账户卡：仅保留「个人账号」，点击跳转个人中心 */}
              <div className="mb-1 p-0.5">
                <button
                  onClick={() => {
                    setUserMenuOpen(false);
                    onOpenSettingsTab?.("user");
                  }}
                  className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-active)]"
                >
                  <User size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                  <span className="min-w-0 flex-1 text-left">个人账号</span>
                  <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                </button>

                {/* 记忆：跨会话持久记忆管理（系统级 + 项目级） */}
                <button
                  onClick={() => {
                    setUserMenuOpen(false);
                    onOpenSettingsTab?.("memory");
                  }}
                  className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-active)]"
                >
                  <Brain size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                  <span className="min-w-0 flex-1 text-left">记忆</span>
                  <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                </button>
              </div>

              {/* 主题三态分段控件 */}
              <div className="flex items-center gap-2.5 rounded-sm px-2 py-1.5">
                <Sun size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                <span className="min-w-0 flex-1 text-13 text-[var(--color-text-primary)]">主题</span>
                <div className="flex items-center gap-0.5 rounded-full bg-[var(--color-bg-active)] p-0.5">
                  {(
                    [
                      { key: "dark", icon: <Moon size={13} />, label: "深色" },
                      { key: "light", icon: <Sun size={13} />, label: "浅色" },
                      { key: "system", icon: <Monitor size={13} />, label: "跟随系统" },
                    ] as const
                  ).map((opt) => (
                    <Tooltip key={opt.key} content={opt.label} side="top">
                      <button
                        onClick={() => onSetTheme(opt.key)}
                        aria-label={opt.label}
                        className={`flex h-[22px] w-6 items-center justify-center rounded-full transition-colors ${
                          themePref === opt.key
                            ? "bg-[var(--color-accent)] text-[var(--color-bg-panel)]"
                            : "text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                        }`}
                      >
                        {opt.icon}
                      </button>
                    </Tooltip>
                  ))}
                </div>
              </div>

              {/* 连接 IM：绿点 + 已接入数 */}
              <button
                onClick={() => {
                  setUserMenuOpen(false);
                  setChannelQuickOpen(true);
                }}
                className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                <MessageCircle size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                <span className="min-w-0 flex-1 text-left">连接 IM</span>
                <span className="flex items-center gap-1.5 text-12 text-[var(--color-text-secondary)]">
                  <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-success)]" />
                  已接入 {channelCount}
                </span>
                <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              </button>

              {/* 设置 */}
              <button
                onClick={() => {
                  setCurrentView("settings");
                  setUserMenuOpen(false);
                }}
                className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                <Settings size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                <span className="min-w-0 flex-1 text-left">设置</span>
                <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              </button>

              {/* 使用说明：外链打开在线帮助文档（系统浏览器） */}
              <button
                onClick={() => {
                  setUserMenuOpen(false);
                  openExternal(HELP_DOC_URL);
                }}
                className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                <LifeBuoy size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
                <span className="min-w-0 flex-1 text-left">使用说明</span>
                <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              </button>

              {/* 软件更新：常驻入口，行内展示状态并完成操作（浏览器环境隐藏） */}
              {updaterVisible && (
                <Tooltip
                  content={
                    updateStatus === "available"
                      ? updateAvailable
                        ? "下载并安装更新"
                        : "前往 GitHub Release 重装升级"
                      : updateStatus === "error"
                        ? updateRawError
                          ? `${updateError}（详细信息：${updateRawError}）`
                          : updateError
                        : ""
                  }
                  variant="multiline"
                  disabled={updateStatus !== "available" && updateStatus !== "error"}
                  side="top"
                  wrapperClassName="block w-full"
                >
                  <button
                    onClick={() => {
                      if (updateStatus === "downloaded" || updateNeedsRestart) {
                        void restartApp();
                      } else if (updateStatus === "available" || (updateStatus === "error" && updateAvailable)) {
                        if (updateStatus === "available" && !updateAvailable) {
                          // macOS：无 updater 句柄（手动重装流程），打开 GitHub Release 页。
                          openExternal(RELEASES_PAGE_URL);
                        } else {
                          void downloadAndInstall();
                        }
                      } else if (updateStatus !== "downloading" && updateStatus !== "installing" && updateStatus !== "checking") {
                        void useUpdateStore.getState().checkForUpdate();
                      }
                    }}
                    disabled={updateStatus === "downloading" || updateStatus === "installing" || updateStatus === "checking"}
                    className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:cursor-default disabled:hover:bg-transparent"
                  >
                  {updateStatus === "downloading" || updateStatus === "installing" || updateStatus === "checking" ? (
                    <Loader2 size={15} className="shrink-0 animate-spin text-[var(--color-accent)]" />
                  ) : updateStatus === "downloaded" || updateNeedsRestart ? (
                    <RotateCcw size={15} className="shrink-0 text-[var(--color-accent)]" />
                  ) : updateStatus === "error" ? (
                    <AlertCircle size={15} className="shrink-0 text-[var(--color-error)]" />
                  ) : (
                    <Download
                      size={15}
                      className={`shrink-0 ${
                        updateStatus === "available"
                          ? "text-[var(--color-accent)]"
                          : "text-[var(--color-text-secondary)]"
                      }`}
                    />
                  )}
                  <span className="min-w-0 flex-1 text-left">
                    {updateStatus === "checking"
                      ? "检查更新中"
                      : updateStatus === "downloading"
                        ? "下载更新中"
                        : updateStatus === "installing"
                          ? "正在安装更新"
                          : updateStatus === "downloaded" || updateNeedsRestart
                            ? "重启后生效"
                            : updateStatus === "error"
                              ? updateNeedsRestart
                                ? "更新未完成"
                                : "更新检查失败"
                              : "软件更新"}
                  </span>
                  <span
                    className={`shrink-0 text-12 ${
                      updateStatus === "idle" ? "text-[var(--color-accent)]" : "text-[var(--color-text-tertiary)]"
                    }`}
                  >
                    {updateStatus === "idle"
                      ? "检查更新"
                      : updateStatus === "checking"
                        ? "请稍候"
                        : updateStatus === "downloading"
                          ? `${updatePercent}%`
                          : updateStatus === "installing"
                            ? "安装中"
                            : updateStatus === "downloaded" || updateNeedsRestart
                              ? "重启应用"
                              : updateStatus === "error"
                                ? updateNeedsRestart
                                  ? "重启应用"
                                  : "重试"
                                : updateStatus === "upToDate"
                                  ? "已是最新"
                                  : updateAvailable
                                    ? `v${updateAvailable.version}`
                                    : updateManualVersion
                                      ? `v${updateManualVersion}`
                                      : ""}
                  </span>
                  <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                  </button>
                </Tooltip>
              )}

              <div className="my-1 border-t border-[var(--color-border-default)]" />

              {/* 退出登录 */}
              <button
                onClick={() => {
                  setUserMenuOpen(false);
                  logout().catch((err) => {
                    // 登出守卫 409（用户级数据隔离阶段四）：仍有会话运行被后端拒绝，
                    // 保持登录态并提示先停止会话。
                    useToastStore.getState().addToast("error", "登出失败", apiErrorMessage(err));
                  });
                }}
                className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
              >
                <LogOut size={15} className="shrink-0 text-[var(--color-text-tertiary)]" />
                <span className="min-w-0 flex-1 text-left">退出登录</span>
              </button>
            </div>
          </PopoverPanel>

          {/* 渠道快捷连接弹窗（手机 icon 入口） */}
          <ChannelQuickConnect
            isOpen={channelQuickOpen}
            onClose={() => setChannelQuickOpen(false)}
          />
        </div>
      )}
    </aside>
  );
}

/** 会话行：普通会话平铺展示，任务运行行（taskRun）无图标与重命名入口，主标签展示运行时间。 */
function SessionItem({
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
        group relative flex h-[var(--sidebar-row-h)] items-center gap-2 rounded-[var(--sidebar-row-radius)] px-2 cursor-pointer text-sm transition-colors duration-200 outline-none focus-visible:shadow-[var(--focus-ring)]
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

/** 定时任务组行：折叠展示同一任务的多次运行会话，展开后渲染运行行。 */
function TaskGroupItem({
  group,
  expanded,
  containsActive,
  anyRunning,
  onToggle,
  children,
}: {
  group: TaskGroup;
  expanded: boolean;
  containsActive: boolean;
  anyRunning: boolean;
  onToggle: () => void;
  children: React.ReactNode;
}) {
  return (
    <div className="space-y-0.5">
      <Tooltip content={group.title} variant="multiline" side="top" wrapperClassName="block w-full">
        <button
          onClick={onToggle}
          className="group/tg flex w-full items-center gap-2 px-2 py-1.5 rounded-xs text-left transition-colors hover:bg-[var(--sidebar-hover-bg)]"
        >
          {expanded ? (
            <ChevronDown size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          ) : (
            <ChevronRight size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          )}
          <Clock
            size={14}
            className={`shrink-0 ${containsActive ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)] opacity-80 group-hover/tg:opacity-100"}`}
          />
          <span
            className={`min-w-0 flex-1 truncate text-13 leading-4 ${containsActive ? "font-medium text-[var(--color-accent)]" : "font-normal text-[var(--sidebar-strong)]"}`}
          >
            {group.title}
          </span>
          <span className="shrink-0 text-11 text-[var(--sidebar-soft-text)]">{group.sessions.length}</span>
          {anyRunning && (
            <Loader2 size={12} className={`animate-spin shrink-0 ${containsActive ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)]"}`} />
          )}
        </button>
      </Tooltip>
      {expanded && <div className="ml-2 space-y-0.5">{children}</div>}
    </div>
  );
}
