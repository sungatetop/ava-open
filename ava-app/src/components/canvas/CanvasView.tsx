import React, { useEffect, useId, useRef, useState } from "react";
import { AnimatePresence, motion, useAnimation } from "framer-motion";
import { SPRING_DRAG, TRANSITION_CROSSFADE } from "../../constants/motion";
import { X, Plus, FolderTree, Layout, Code, FileText, Image as ImageIcon, Folder, Terminal, Globe, MessageSquare, Video, AudioLines, Table, Presentation, Users, ListChecks, AlertTriangle } from "lucide-react";
import { Artifact } from "../../types/canvas";
import { ErrorBoundary } from "../common/ErrorBoundary";
import { useCanvasStore } from "../../store/canvasStore";
import { useBrowserStore } from "../../store/browserStore";
import { useChatStore } from "../../store/chatStore";
import { useNativeOverlayStore } from "../../store/nativeOverlayStore";
import { destroyTabWebview, getBrowserPage } from "../../utils/browserPage";
import { CHAT_AREA_MIN_WIDTH } from "../../constants/layout";
import { ArtifactContent } from "./ArtifactContent";
import { FileEditorView } from "./FileEditorView";
import { WorkspaceTreePanel } from "./WorkspaceTreePanel";
import { Tooltip } from "../common/Tooltip";

interface CanvasViewProps {
  width: number;
  setWidth: (width: number) => void;
  /** 拖拽允许的最大宽度：宿主按「窗口宽 - 对话区最小宽度 - 其他已开面板」计算；
      缺省为窗口宽 - 对话区最小宽度。 */
  maxWidth?: number;
  /** 工作区路径覆盖（传入者决定 Canvas 浏览哪个工作区，如团队工作空间）；缺省沿用内部派生。 */
  workspacePath?: string;
  /** 是否显示「功能」类入口（欢迎页功能卡片与 + 新增功能标签菜单）；
      群资源等文件专用工作区传 false 隐藏，默认显示。 */
  showHomeTools?: boolean;
  /** 追加到根节点的类名（如调用方需要为自己的布局变化加过渡）。 */
  className?: string;
}

export function CanvasView({ width, setWidth, maxWidth, workspacePath: workspacePathProp, showHomeTools = true, className = "" }: CanvasViewProps) {
  const { setIsOpen, activeArtifact, activeArtifactId, artifacts, setArtifact, switchArtifact, closeArtifact } = useCanvasStore();
  const browserTabs = useBrowserStore((state) => state.tabs);
  const browserActiveTabId = useBrowserStore((state) => state.activeTabId);
  const addBrowserTab = useBrowserStore((state) => state.addTab);
  const closeBrowserTab = useBrowserStore((state) => state.closeTab);
  const switchBrowserTab = useBrowserStore((state) => state.switchTab);
  const currentWorkspaceId = useChatStore((state) => state.currentWorkspaceId);
  const workspaces = useChatStore((state) => state.workspaces);
  const sessions = useChatStore((state) => state.sessions);
  const currentSessionId = useChatStore((state) => state.currentSessionId);
  // 当前工作区绝对路径（供 FileEditorView 文件树加载）。
  // 与对话输入区「选择工作区」的路径保持一致：输入区选择工作区会写入 currentWorkspaceId，
  // 故取 currentWorkspaceId 对应工作区的 path（用户显式选择，与 Canvas 目录一致）。
  // 若尚未选择，兜底当前会话绑定的 workspace_path。
  // 嵌入模式（forceOpen）下优先使用外部传入的工作区路径（如团队工作空间）。
  // 不再兜底 sessions[0] / workspaces[0]：那会把工作区静默指到任意一条会话或任意
  // 一个工作区（管家等无工作区概念的视图最易命中），属无依据的隐式行为（评审 H3）。
  const derivedWorkspacePath =
    workspaces.find((w) => w.id === currentWorkspaceId)?.path ??
    sessions.find((s) => s.id === currentSessionId)?.workspace_path;
  const workspacePath = workspacePathProp ?? derivedWorkspacePath;
  const [isResizing, setIsResizing] = useState(false);
  const [isAddTabMenuOpen, setIsAddTabMenuOpen] = useState(false);
  // 工作区文件树开关（canvas 级唯一侧板，状态跨 tab 保留）。
  const [isTreeOpen, setIsTreeOpen] = useState(false);
  // 文件产出型轮次完成后的自动展开信号（C-2）：自增即展开文件树，
  // 用户手动收起不会被重复弹开（只在 seq 变化时响应）。
  const treeRevealSeq = useCanvasStore((s) => s.treeRevealSeq);
  useEffect(() => {
    if (treeRevealSeq > 0) setIsTreeOpen(true);
  }, [treeRevealSeq]);
  // tab 切换的内容交叉淡入（ADR-015 D5）：120ms、不做位移。
  // 用动画 commands 驱动容器 opacity，而不给内容区加 key —— key 变化会整树重挂载，
  // 直接销毁浏览器 tab 的原生 webview 与 Monaco 实例；此处 DOM 与内部状态全部保留。
  const contentControls = useAnimation();
  useEffect(() => {
    if (!activeArtifactId) return;
    void contentControls.start({ opacity: [0.4, 1], transition: TRANSITION_CROSSFADE });
  }, [activeArtifactId, contentControls]);
  // layoutId 必须按实例唯一：管家悬浮窗与对话页的 Canvas 可能同时挂载，
  // 复用同一 layoutId 会让两个实例的激活下划线互相「飞过去」。
  const tabIndicatorLayoutId = `canvas-active-tab-${useId()}`;
  const nativeOverlayCount = useNativeOverlayStore((s) => s.count);
  const addTabMenuRef = useRef<HTMLDivElement>(null);
  /** 上一轮浏览器 tab id 集合：识别 BrowserView 未挂载期间被关闭的 tab，兜底销毁其 webview。 */
  const prevBrowserTabIdsRef = useRef<Set<string>>(new Set());

  // 同步：浏览器标签变化时，清理无对应浏览器标签的 canvas 浏览器 artifact，并更新标题。
  useEffect(() => {
    const canvasState = useCanvasStore.getState();
    const currentArtifacts = canvasState.artifacts;
    const browserTabIds = new Set(browserTabs.map((t) => t.id));
    // BrowserView 未挂载时（活跃 artifact 非浏览器）tab 被关闭：其 webview 无人销毁，
    // 此处按前后差集兜底回收；页面已注册说明 BrowserView 在挂载中自行负责，跳过。
    for (const removedId of prevBrowserTabIdsRef.current) {
      if (!browserTabIds.has(removedId) && !getBrowserPage(removedId)) {
        void destroyTabWebview(removedId);
      }
    }
    prevBrowserTabIdsRef.current = browserTabIds;
    const browserArtifacts = currentArtifacts.filter((a) => a.type === "browser");
    // 清理孤立的 canvas artifact（对应浏览器标签已被关闭）
    browserArtifacts.forEach((a) => {
      if (!browserTabIds.has(a.id)) {
        canvasState.closeArtifact(a.id);
      }
    });
    // 同步标题（浏览器标签加载后 title 会更新）
    browserTabs.forEach((bt) => {
      const existing = currentArtifacts.find((a) => a.id === bt.id);
      if (existing && bt.title && bt.title !== "Loading..." && existing.title !== bt.title) {
        canvasState.setArtifact({ ...existing, title: bt.title });
      }
    });
  }, [browserTabs]);

  // 同步：canvas 切换到浏览器 artifact 时，同步切换浏览器活跃标签。
  useEffect(() => {
    if (activeArtifact?.type === "browser" && activeArtifactId && activeArtifactId !== browserActiveTabId) {
      switchBrowserTab(activeArtifactId);
    }
  }, [activeArtifactId, activeArtifact, browserActiveTabId, switchBrowserTab]);

  const handleCloseArtifact = (artifactId: string) => {
    const artifact = artifacts.find((a) => a.id === artifactId);
    if (artifact?.type === "browser") {
      closeBrowserTab(artifactId);
    }
    closeArtifact(artifactId);
  };

  const startResizing = React.useCallback((event: React.MouseEvent) => {
    event.preventDefault();
    setIsResizing(true);
  }, []);

  useEffect(() => {
    const stopResizing = () => setIsResizing(false);
    const resize = (event: MouseEvent) => {
      if (!isResizing) return;
      const newWidth = window.innerWidth - event.clientX;
      // 上限取「窗口宽的 80%」与「宿主预留的对话区最小宽度」中较小者，避免对话区被过度挤压。
      const maxCanvasWidth = Math.min(window.innerWidth * 0.8, maxWidth ?? window.innerWidth - CHAT_AREA_MIN_WIDTH);
      if (newWidth > 300 && newWidth < maxCanvasWidth) {
        setWidth(newWidth);
      }
    };

    const handleClickOutside = (event: MouseEvent) => {
      const target = event.target as Element;
      if (addTabMenuRef.current?.contains(target)) return;
      // 点击 + 按钮本身交给 onClick toggle，避免"先关闭再重开"导致无法收起
      if (target.closest?.("[data-add-tab-toggle]")) return;
      setIsAddTabMenuOpen(false);
    };

    window.addEventListener("mousemove", resize);
    window.addEventListener("mouseup", stopResizing);
    window.addEventListener("mousedown", handleClickOutside);
    return () => {
      window.removeEventListener("mousemove", resize);
      window.removeEventListener("mouseup", stopResizing);
      window.removeEventListener("mousedown", handleClickOutside);
    };
  }, [isResizing, setWidth, maxWidth]);

  const openToolTab = (type: "file" | "chat" | "terminal" | "review" | "browser") => {
    setIsAddTabMenuOpen(false);
    const titleMap: Record<string, string> = {
      file: "打开文件",
      chat: "新会话",
      terminal: "终端",
      review: "审查",
      browser: "浏览器",
    };

    // 浏览器标签走 browserStore：每个 URL 标签对应一个 canvas artifact，ID 保持一致避免重复。
    if (type === "browser") {
      const newId =
        (globalThis.crypto as Crypto | undefined)?.randomUUID?.() ||
        `browser-${Date.now()}-${Math.random().toString(36).substring(7)}`;
      addBrowserTab("https://www.bing.com", newId);
      setArtifact({
        id: newId,
        title: "新标签页",
        type: "browser",
        content: "",
      });
      return;
    }

    const count = artifacts.filter((a) => a.type === type).length + 1;
    setArtifact({
      id: `tool-${type}-${Date.now()}`,
      title: count === 1 ? titleMap[type] : `${titleMap[type]} ${count}`,
      type,
      content: "",
    });
  };

  const getArtifactIcon = (artifact: Artifact) => {
    switch (artifact.type) {
      case "code": return <Code size={14} />;
      case "markdown": return <FileText size={14} />;
      case "html": return <Layout size={14} />;
      case "image": return <ImageIcon size={14} />;
      case "video": return <Video size={14} />;
      case "audio": return <AudioLines size={14} />;
      case "pdf": return <FileText size={14} />;
      case "word": return <FileText size={14} />;
      case "spreadsheet": return <Table size={14} />;
      case "slides": return <Presentation size={14} />;
      case "react": return <Code size={14} />;
      case "file": return <Folder size={14} />;
      case "browser": return <Globe size={14} />;
      case "terminal": return <Terminal size={14} />;
      case "review": return <FileText size={14} />;
      case "chat": return <MessageSquare size={14} />;
      case "butler_workbench": return <Layout size={14} />;
      case "agent_team_panel": return <Users size={14} />;
      case "group_panel": return <Users size={14} />;
      case "work_panel": return <ListChecks size={14} />;
      default: return <FileText size={14} />;
    }
  };

  return (
    <motion.div
      initial={{ opacity: 0, x: 50 }}
      animate={{ opacity: 1, x: 0 }}
      exit={{ opacity: 0, x: 50 }}
      transition={SPRING_DRAG}
      className={`h-full flex flex-col bg-[var(--color-bg-app)] overflow-hidden relative theme-transition ${className}`}
      style={{ width: `${width}px` }}
    >
      {/* 拖拽分隔条（方案 C：常驻 hairline 带 + 中段亮块握把）。
          静止态：6px 淡带（border-subtle）+ 居中 2×24 亮块（border-default），常驻可见；
          悬停：亮块拉长到 40px 并点亮为 accent；拖拽中：持续高亮 + 淡色带，防止视觉丢失。
          握把绝对定位居中，不占布局；色值全走 design token，亮暗主题免适配。 */}
      <div
        onMouseDown={startResizing}
        className={`group/sp absolute left-0 top-0 w-1.5 h-full cursor-col-resize z-10 transition-colors ${isResizing ? "bg-[var(--color-accent-subtle)]" : "bg-[var(--color-border-subtle)]"}`}
      >
        <span
          className={`absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 w-0.5 rounded-full transition-[height,background-color] duration-[var(--duration-fast)] ease-[var(--ease-out)] ${
            isResizing
              ? "h-10 bg-[var(--color-accent)]"
              : "h-6 bg-[var(--color-border-default)] group-hover/sp:h-10 group-hover/sp:bg-[var(--color-accent)]"
          }`}
        />
      </div>

      <div className="relative h-10 flex items-stretch justify-between bg-[var(--color-bg-app)] theme-transition shrink-0">
        {/* pl-1.5 让出左侧 6px 拖拽分隔条宽度：否则激活标签的 accent 下划线会从 x=0 起绘制，
            透过半透明分隔带显形，视觉上侵入 splitter 区域。 */}
        <div className="scrollbar-hide flex min-w-0 flex-1 overflow-x-auto pl-1.5">
          {artifacts.length > 0 ? (
            artifacts.map((artifact) => {
              const isActive = artifact.id === activeArtifactId;
              return (
                <Tooltip
                  key={artifact.id}
                  content={artifact.filePath || artifact.title}
                  variant="multiline"
                  side="bottom"
                  wrapperClassName="flex h-full min-w-[110px] max-w-[170px]"
                >
                  <button
                    type="button"
                    onClick={() => switchArtifact(artifact.id)}
                    className={`group relative flex h-full w-full items-center gap-2 rounded-t-sm px-3 text-left text-12 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--color-accent)]/40 ${
                      isActive
                        ? "bg-[var(--color-bg-panel)] text-[var(--color-text-primary)]"
                        : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                    }`}
                  >
                    {/* 激活下划线用 layoutId 共享元素滑动（对齐设置页/会话列表的胶囊），
                        替代原先 border-b-2 的瞬时跳变（ADR-015 D5）。 */}
                    {isActive && (
                      <motion.span
                        layoutId={tabIndicatorLayoutId}
                        transition={SPRING_DRAG}
                        aria-hidden="true"
                        className="absolute inset-x-0 bottom-0 h-0.5 bg-[var(--color-accent)]"
                      />
                    )}
                    <span className={isActive ? "text-[var(--color-accent)]" : "text-[var(--color-text-tertiary)]"}>
                      {getArtifactIcon(artifact)}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium">{artifact.title}</span>
                    <span
                      role="button"
                      tabIndex={0}
                      aria-label="关闭标签"
                      onClick={(event) => {
                        event.stopPropagation();
                        handleCloseArtifact(artifact.id);
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          event.stopPropagation();
                          handleCloseArtifact(artifact.id);
                        }
                      }}
                      className={`grid h-5 w-5 shrink-0 place-items-center rounded-xs text-[var(--text-muted)] transition-[background-color,color,opacity] duration-[var(--duration-fast)] ease-[var(--ease-out)] hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)] ${
                        isActive ? "opacity-100" : "opacity-0 group-hover:opacity-100"
                      }`}
                    >
                      <X size={13} />
                    </span>
                  </button>
                </Tooltip>
              );
            })
          ) : (
            <div className="group flex h-full items-center gap-2 px-3 text-12 text-[var(--color-text-secondary)]">
              <Folder size={14} className="text-[var(--color-accent)]" />
              <span className="font-medium text-[var(--color-text-primary)]">工作台</span>
              <Tooltip content="收起 Canvas" side="bottom">
                <span
                  role="button"
                  tabIndex={0}
                  aria-label="收起 Canvas"
                  onClick={(event) => {
                    event.stopPropagation();
                    setIsOpen(false);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      event.stopPropagation();
                      setIsOpen(false);
                    }
                  }}
                  className="grid h-5 w-5 shrink-0 place-items-center rounded-xs text-[var(--text-muted)] transition-[background-color,color,opacity] duration-[var(--duration-fast)] ease-[var(--ease-out)] hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
                >
                  <X size={13} />
                </span>
              </Tooltip>
            </div>
          )}

          {/* + 新增功能标签：仅功能可用时显示（群资源等文件专用工作区隐藏） */}
          {showHomeTools && (
            <Tooltip content="新增功能标签" side="bottom">
              <button
                type="button"
                onClick={() => setIsAddTabMenuOpen((open) => !open)}
                aria-label="新增功能标签"
                className="grid h-full w-8 shrink-0 place-items-center text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
              >
                <Plus size={16} />
              </button>
            </Tooltip>
          )}

          {isAddTabMenuOpen && (
            <div className="mx-1.5 my-2.5 h-6 w-px bg-[var(--color-border-subtle)]" aria-hidden="true" />
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1 px-2">
          <Tooltip content={isTreeOpen ? "隐藏工作区文件树" : "显示工作区文件树"} side="bottom">
            <button
              type="button"
              onClick={() => setIsTreeOpen((v) => !v)}
              aria-label={isTreeOpen ? "隐藏工作区文件树" : "显示工作区文件树"}
              className={`grid h-7 w-7 place-items-center rounded-sm transition-colors hover:bg-[var(--color-bg-hover)] ${
                isTreeOpen
                  ? "text-[var(--color-accent)]"
                  : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              <FolderTree size={16} />
            </button>
          </Tooltip>
        </div>
      </div>

      {/* 新增功能标签：横向内联展开，占据文档流位置下推内容区，避免遮挡原生 webview。
          高度从 0 展开，避免面板瞬间插入把内容区「顶一下」（ADR-015 D5）。 */}
      <AnimatePresence initial={false}>
        {isAddTabMenuOpen && (
          <motion.div
            ref={addTabMenuRef}
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={TRANSITION_CROSSFADE}
            className="hairline-b flex shrink-0 flex-wrap items-center gap-1 overflow-hidden bg-[var(--color-bg-app)] px-3 py-1.5 theme-transition"
          >
            <span className="mr-1 text-11 text-[var(--color-text-tertiary)]">新增</span>
            {([
              { type: "file", label: "文件", Icon: Folder },
              { type: "chat", label: "新会话", Icon: MessageSquare },
              { type: "review", label: "审查", Icon: FileText },
              { type: "terminal", label: "终端", Icon: Terminal },
              { type: "browser", label: "浏览器", Icon: Globe },
            ] as const).map(({ type, label, Icon }) => (
              <button
                key={type}
                type="button"
                onClick={() => openToolTab(type)}
                className="flex h-7 items-center gap-1.5 rounded-sm px-2.5 text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <Icon size={13} className="text-[var(--color-text-tertiary)]" />
                <span>{label}</span>
              </button>
            ))}
          </motion.div>
        )}
      </AnimatePresence>

      {/* pl-1.5 让出左侧 6px 拖拽分隔条宽度：内容区（如 HTML 预览 iframe / 图片等
          自带不透明背景的面板）若从 x=0 起铺满，会垫在半透明分隔带之下，令 splitter
          在深浅色页面上均不可见。与上方标签栏的 pl-1.5 同一约定。 */}
      <div className="flex-1 min-h-0 flex overflow-hidden pl-1.5">
        <motion.div animate={contentControls} className="min-w-0 flex-1 overflow-hidden">
          {artifacts.length === 0 ? (
            <FileEditorView onOpenTool={openToolTab} showTools={showHomeTools} />
          ) : (
            <ErrorBoundary
              fallback={(err) => (
                <div className="h-full flex flex-col items-center justify-center gap-3 p-6 text-center">
                  <AlertTriangle size={28} className="text-[var(--color-text-tertiary)]" />
                  <p className="text-sm text-[var(--color-text-secondary)]">该标签内容渲染失败</p>
                  <p className="text-12 text-[var(--color-text-tertiary)]">{err.message}</p>
                  <p className="text-12 text-[var(--color-text-tertiary)]">可切换其他标签页继续工作</p>
                </div>
              )}
            >
              <ArtifactContent
                artifact={activeArtifact}
                workspacePath={workspacePath}
                isOverlayBlocked={nativeOverlayCount > 0}
              />
            </ErrorBoundary>
          )}
        </motion.div>

        {/* 工作区文件树：canvas 级常驻侧板（唯一实例，展开状态跨 tab 保留）。 */}
        <WorkspaceTreePanel workspacePath={workspacePath} open={isTreeOpen} />
      </div>
    </motion.div>
  );
}
