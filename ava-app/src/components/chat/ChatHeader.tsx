import { Layout, MessageSquare, ListTodo, Waypoints } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import { useChatStore } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import { CANVAS_SCOPE_CHAT, useCanvasStore } from "../../store/canvasStore";
import { openWorkPanelTab, WORK_PANEL_ARTIFACT_ID } from "./workpanel/WorkPanelArtifact";

interface ChatHeaderProps {
  isCanvasOpen: boolean;
  onCanvasClick: () => void;
}

export function ChatHeader({ isCanvasOpen, onCanvasClick }: ChatHeaderProps) {
  const { currentSessionId, sessions } = useChatStore();
  const currentSession = sessions.find((session) => session.id === currentSessionId);
  const sessionTitle = currentSession?.title || "新对话";
  // 会话轨迹视图切换（独立视图，标题右侧入口）：chat ↔ trajectory。
  const currentView = useAppViewStore((s) => s.currentView);
  const setCurrentView = useAppViewStore((s) => s.setCurrentView);
  const isTrajectory = currentView === "trajectory";
  // 工作面板手动入口：标签被关闭/画布收起后可由此重新打开（todo 自动展开之外的常驻入口）。
  // 激活态跟随对话画布的当前标签；点击创建/激活工作面板标签，画布收起时一并展开。
  const isWorkPanelActive = useCanvasStore(
    (s) => s.scope === CANVAS_SCOPE_CHAT && s.activeArtifactId === WORK_PANEL_ARTIFACT_ID && s.isOpen,
  );
  const openWorkPanel = () => {
    openWorkPanelTab();
    useCanvasStore.getState().setIsOpen(true);
  };

  return (
    <header className="flex h-12 items-center justify-between bg-[var(--color-bg-app)] px-5 theme-transition">
      <div className="flex min-w-0 items-center gap-2">
        <MessageSquare className="h-4 w-4 shrink-0 text-[var(--color-text-primary)]" />
        <span className="max-w-[200px] truncate text-sm font-semibold text-[var(--color-text-primary)]">
          {sessionTitle}
        </span>
      </div>

      <div className="flex items-center gap-2">
        {/* 工作面板入口：todo 自动展开之外的手动打开/回前台入口（纯图标，语义走 Tooltip）。
            UX 报告缺陷⑫：tooltip/aria 随激活态变化（"打开工作面板" / "工作面板已打开"），
            避免点击后画布按钮切到「关闭画布」时被误读为"打开的是画布面板"。 */}
        <Tooltip content={isWorkPanelActive ? "工作面板已打开" : "打开工作面板"} side="bottom">
          <button
            onClick={openWorkPanel}
            aria-label={isWorkPanelActive ? "工作面板已打开" : "打开工作面板"}
            className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md transition-colors ${
              isWorkPanelActive
                ? "border border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                : "border border-transparent text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            <ListTodo className="h-4 w-4" />
          </button>
        </Tooltip>

        {/* 会话轨迹视图切换：标题右侧入口，chat ↔ trajectory 独立视图切换（纯图标）。
            Waypoints：节点链路意象（多轮步骤/工具调用串成轨迹），比 GitBranch 更贴合会话轨迹语义 */}
        <Tooltip content={isTrajectory ? "返回对话" : "查看当前会话轨迹"} side="bottom">
          <button
            onClick={() => setCurrentView(isTrajectory ? "chat" : "trajectory")}
            aria-label={isTrajectory ? "返回对话" : "查看当前会话轨迹"}
            className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md transition-colors ${
              isTrajectory
                ? "border border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                : "border border-transparent text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            <Waypoints className="h-4 w-4" />
          </button>
        </Tooltip>

        <div className="mx-1 h-5 w-px bg-[var(--color-border-default)]" />
        <Tooltip content={isCanvasOpen ? "关闭画布" : "打开画布"} side="bottom">
          <button
            onClick={onCanvasClick}
            aria-label={isCanvasOpen ? "关闭画布" : "打开画布"}
            className={`flex h-7 w-7 items-center justify-center rounded-md transition-colors ${
              isCanvasOpen
                ? "border border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                : "border border-transparent text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            <Layout className="h-4 w-4" />
          </button>
        </Tooltip>
      </div>
    </header>
  );
}
