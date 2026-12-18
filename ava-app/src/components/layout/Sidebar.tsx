import React, { useEffect, useMemo, useState } from "react";
import {
  MessageSquare,
  BellRing,
  Network,
  Clock,
  Layers,
  Command,
  Pencil,
  Plus,
  FolderOpen,
  Trash2,
} from "lucide-react";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { SidebarLink } from "../common/SidebarLink";
import { PopoverPanel } from "../common/PopoverPanel";
import { TeamSidebarPanel } from "../team/TeamSidebarPanel";
import { useChannelActions } from "../settings/channel/useChannelActions";
import { useShallow } from "zustand/react/shallow";
import { useChatStore, Session } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import { workspacesApi } from "../../api/workspaces";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import { View, SettingsTab } from "../../types/ui";
import type { ThemePreference } from "../../hooks/useTheme";
import { basename } from "../../utils/workspace";
import { SidebarUserMenu } from "./sidebar/SidebarUserMenu";
import { SessionSearch } from "./sidebar/SessionSearch";
import { WorkspaceSection } from "./sidebar/WorkspaceSection";
import {
  PAGE_SIZE,
  WS_MENU_ITEM,
  isGroupWorkspaceSession,
  type TaskGroup,
  type WorkspaceEntry,
  type WorkspaceGroup,
} from "./sidebar/sidebarShared";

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

  // 渠道连接状态（面板「连接 IM」行的已接入数）
  const channelState = useChannelActions();
  const channelCount = channelState.channels.filter((c) => c.registered).length;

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

  // 会话搜索（B-1）：本地按标题过滤，不发起后端请求；空查询即常规列表。
  const [searchQuery, setSearchQuery] = useState("");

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
  const workspaceGroupList = useMemo<WorkspaceGroup[]>(() => {
    const list: WorkspaceGroup[] = Array.from(sessionGroups.entries()).map(([id, groupSessions]) => ({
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

  // 搜索态下的分组与条目：标题大小写不敏感包含匹配；任务组只要组内任一运行命中即整组保留。
  // 空分组在搜索时全部隐藏（含已注册但无会话的工作空间），避免结果区出现无关标题。
  const normalizedQuery = searchQuery.trim().toLowerCase();
  const searching = normalizedQuery.length > 0;
  const filteredWorkspaceGroupList = useMemo(() => {
    if (!normalizedQuery) return workspaceGroupList;
    return workspaceGroupList.filter(
      (g) => g.sessions.length > 0 && g.sessions.some((s) => s.title.toLowerCase().includes(normalizedQuery)),
    );
  }, [workspaceGroupList, normalizedQuery]);
  const filteredWorkspaceEntries = useMemo(() => {
    if (!normalizedQuery) return workspaceEntries;
    const map = new Map<string, WorkspaceEntry[]>();
    for (const [workspaceId, entries] of workspaceEntries) {
      const kept: WorkspaceEntry[] = [];
      for (const entry of entries) {
        if (entry.kind === "session") {
          if (entry.session.title.toLowerCase().includes(normalizedQuery)) kept.push(entry);
          continue;
        }
        const hitSessions = entry.group.sessions.filter((s) => s.title.toLowerCase().includes(normalizedQuery));
        if (hitSessions.length > 0) kept.push({ kind: "taskGroup", group: { ...entry.group, sessions: hitSessions } });
      }
      if (kept.length > 0) map.set(workspaceId, kept);
    }
    return map;
  }, [workspaceEntries, normalizedQuery]);
  const searchResultCount = searching ? filteredWorkspaceGroupList.reduce((n, g) => n + g.sessions.filter((s) => s.title.toLowerCase().includes(normalizedQuery)).length, 0) : null;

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
            className={`absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 w-0.5 rounded-full transition-[height,background-color] duration-[var(--duration-fast)] ease-[var(--ease-out)] ${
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
            {/* 两个模式对新用户无自解释能力：补 tooltip 说明 + aria-pressed 选中态语义 */}
            <Tooltip
              content="单智能体模式：与一个 AI 助手对话完成任务，侧栏为会话与工作空间"
              variant="multiline"
              side="bottom"
              wrapperClassName="flex flex-1"
            >
              <button
                onClick={() => handleModeChange("solo")}
                aria-pressed={!teamMode}
                className={`flex-1 rounded-xs py-1 text-12 font-semibold tracking-wide transition-all ${
                  !teamMode
                    ? "bg-[var(--color-bg-panel)] text-[var(--color-accent)] shadow-sm"
                    : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
                }`}
              >
                SOLO
              </button>
            </Tooltip>
            <Tooltip
              content="团队模式：多个智能体协作，侧栏切换为同事群聊与智能体团队"
              variant="multiline"
              side="bottom"
              wrapperClassName="flex flex-1"
            >
              <button
                onClick={() => handleModeChange("team")}
                aria-pressed={teamMode}
                className={`flex-1 rounded-xs py-1 text-12 font-semibold tracking-wide transition-all ${
                  teamMode
                    ? "bg-[var(--color-bg-panel)] text-[var(--color-info)] shadow-sm"
                    : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
                }`}
              >
                TEAM
              </button>
            </Tooltip>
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

      {/* 会话搜索框：与新建会话一起固定在滚动区之外，列表滚动时始终可用。 */}
      {(currentView === "chat" || currentView === "butler") && !isCollapsed && !teamMode && (
        <div className="shrink-0">
          <SessionSearch value={searchQuery} onChange={setSearchQuery} resultCount={searchResultCount} />
        </div>
      )}

      {/* Team 模式下内容为空：必须让出 flex-1，否则会与团队面板的滚动区平分高度。 */}
      <div className={teamMode ? "hidden" : "flex-1 overflow-x-hidden overflow-y-auto space-y-2"}>
        {/* 会话区在「会话」与「管家」视图都保留：管家视图里仍需新建会话、切换到历史
            会话（点击即切回 chat 视图）。团队模式下由团队面板接管，故排除。 */}
        {(currentView === "chat" || currentView === "butler") && !isCollapsed && !teamMode && (
          <WorkspaceSection
            workspaceGroupList={filteredWorkspaceGroupList}
            workspaceEntries={filteredWorkspaceEntries}
            searching={searching}
            workspaceName={workspaceName}
            expandedWorkspaceIds={expandedWorkspaceIds}
            expandedTaskGroups={expandedTaskGroups}
            visibleCounts={visibleCounts}
            currentSessionId={currentSessionId}
            runningSessions={runningSessions}
            focusedSessionId={focusedSessionId}
            editingSessionId={editingSessionId}
            editTitle={editTitle}
            onToggleWorkspaceGroup={toggleWorkspaceGroup}
            onToggleTaskGroup={toggleTaskGroup}
            onLoadMore={loadMore}
            onCreateTask={createTaskInWorkspace}
            onOpenWsMenu={openWsMenuAt}
            onEditTitleChange={setEditTitle}
            onStartEdit={startEditing}
            onSaveEdit={saveTitle}
            onCancelEdit={cancelEditing}
            onDelete={handleArchiveClick}
            onOpen={handleSwitchSession}
            onTabStopChange={setFocusedSessionId}
          />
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

      {/* 工作空间操作菜单：创建新任务 / 在资源管理器打开 / 删除。
          显隐走 PopoverPanel（dir="down"），与其它下拉同款 spring 进场，不再是纯 CSS 瞬时显隐。 */}
      <PopoverPanel
        open={Boolean(wsMenu)}
        dir="down"
        className="fixed z-[var(--z-context-menu)] w-44 rounded-md bg-[var(--color-bg-panel)] py-1 shadow-[var(--shadow-xl)] theme-transition"
        style={
          wsMenu
            ? {
                left: Math.max(8, Math.min(wsMenu.x, window.innerWidth - 184)),
                top: Math.min(wsMenu.y, window.innerHeight - 180),
              }
            : undefined
        }
      >
        {wsMenu && (
        <div
          data-ws-menu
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
      </PopoverPanel>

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
        <SidebarUserMenu
          themePref={themePref}
          onSetTheme={onSetTheme}
          onOpenSettingsTab={onOpenSettingsTab}
          onOpenSettings={() => setCurrentView("settings")}
          channelCount={channelCount}
        />
      )}
    </aside>
  );
}
