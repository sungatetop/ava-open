import { useEffect, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { useAgentTeamUiStore } from "../../store/agentTeamStore";
import { useTeamDetailStore } from "../../store/teamStore";
import { useAppViewStore } from "../../store/appViewStore";
import { connectTeamEvents } from "../../events";
import { canvasScopeTeam, useCanvasStore } from "../../store/canvasStore";
import { CanvasView } from "../canvas/CanvasView";
import { AgentTeamHeader } from "./AgentTeamHeader";
import { AgentTeamChatPanel } from "./AgentTeamChatPanel";
import { AGENT_TEAM_PANEL_ARTIFACT_ID } from "./AgentTeamPanelArtifact";

/**
 * 团队详情页（两栏布局）：
 *  Header + [聊天主区 | Canvas]。团队面板（运行上下文/成员/任务板/共识 + 系统运行状态）
 *  作为 Canvas 的常驻标签页，进入详情自动打开、离开时关闭（仅团队页可用）。
 *  状态与事件归约全部收敛到 teamStore（teamEventReducer 纯函数），本组件只负责渲染与交互。
 */
interface AgentTeamDetailViewProps {
  teamId: string;
}

/** 创建/激活团队面板标签（固定 id，重复调用只切到前台，不新增 tab）。 */
function openTeamPanelTab(): void {
  useCanvasStore.getState().setArtifact({
    id: AGENT_TEAM_PANEL_ARTIFACT_ID,
    title: "团队面板",
    type: "agent_team_panel",
    content: "",
  });
}

/** 团队面板开关：面板在前台时收起 Canvas，其余情况打开/切到该标签。 */
function toggleTeamPanel(): void {
  const canvas = useCanvasStore.getState();
  if (canvas.isOpen && canvas.activeArtifactId === AGENT_TEAM_PANEL_ARTIFACT_ID) {
    canvas.setIsOpen(false);
    return;
  }
  openTeamPanelTab();
}

export function AgentTeamDetailView({ teamId }: AgentTeamDetailViewProps) {
  const team = useTeamDetailStore((s) => s.team);
  const messages = useTeamDetailStore((s) => s.messages);
  const isLoading = useTeamDetailStore((s) => s.isLoading);
  const isRunning = useTeamDetailStore((s) => s.isRunning);
  const isStopping = useTeamDetailStore((s) => s.isStopping);
  const activeAgentId = useTeamDetailStore((s) => s.activeAgentId);
  const currentTurn = useTeamDetailStore((s) => s.currentTurn);
  const load = useTeamDetailStore((s) => s.load);
  const applyNotice = useTeamDetailStore((s) => s.applyNotice);
  const start = useTeamDetailStore((s) => s.start);
  const stop = useTeamDetailStore((s) => s.stop);
  const sendMessage = useTeamDetailStore((s) => s.sendMessage);

  const focusedAgentId = useAgentTeamUiStore((s) => s.focusedAgentId);
  const setFocusedAgentId = useAgentTeamUiStore((s) => s.setFocusedAgentId);
  const chatView = useAgentTeamUiStore((s) => s.chatView);
  const setChatView = useAgentTeamUiStore((s) => s.setChatView);
  const closeTeamSession = useAppViewStore((s) => s.closeTeamSession);

  // 只认本团队作用域的开合态：首帧作用域可能尚未切换到位，此时按关闭处理，
  // 避免闪现其它视图的 Canvas（评审 S1）。
  const teamScope = canvasScopeTeam(teamId);
  const isCanvasOpen = useCanvasStore((s) => s.scope === teamScope && s.isOpen);
  const isPanelActive = useCanvasStore(
    (s) => s.scope === teamScope && s.isOpen && s.activeArtifactId === AGENT_TEAM_PANEL_ARTIFACT_ID,
  );
  const [canvasWidth, setCanvasWidth] = useState(600);

  useEffect(() => {
    void load(teamId);
  }, [teamId, load]);

  // 团队面板作为 Canvas 常驻标签：先切到本团队作用域（Canvas 按视图彻底隔离，评审 S1），
  // 再创建并切到前台；离开时只关闭本作用域内的面板标签（评审 S2：不再补 setIsOpen）。
  useEffect(() => {
    useCanvasStore.getState().setScope(canvasScopeTeam(teamId));
    openTeamPanelTab();
    return () => {
      useCanvasStore.getState().closeArtifact(AGENT_TEAM_PANEL_ARTIFACT_ID);
    };
  }, [teamId]);

  // WS 事件订阅：全部 notice 交由 store 归约（纯函数 reducer + 异步补数副作用）。
  useEffect(() => {
    if (!teamId) return;
    const conn = connectTeamEvents(teamId, {
      onEvent: (event) => {
        if (event.type !== "notice") return;
        applyNotice({ kind: event.kind, text: event.text });
      },
    });
    return () => conn.close();
  }, [teamId, applyNotice]);

  if (!team) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--color-text-tertiary)]">
        {isLoading ? "加载中..." : "团队不存在"}
      </div>
    );
  }

  return (
    <motion.div
      initial={{ opacity: 0, x: 20 }}
      animate={{ opacity: 1, x: 0 }}
      className="flex flex-col h-full bg-[var(--color-bg-app)] theme-transition"
    >
      <AgentTeamHeader
        team={team}
        isRunning={isRunning}
        isStopping={isStopping}
        isPanelActive={isPanelActive}
        onBack={closeTeamSession}
        onStart={() => void start()}
        onStop={() => void stop()}
        onTogglePanel={toggleTeamPanel}
      />

      <div className="flex-1 flex overflow-hidden min-h-0">
        {/* Left: Chat */}
        <div className="flex-1 flex flex-col min-w-0 min-h-0">
          <AgentTeamChatPanel
            messages={messages}
            isLoading={isLoading}
            isRunning={isRunning}
            agentConfigs={team.agent_configs ?? []}
            activeAgentId={activeAgentId}
            currentTurn={currentTurn}
            focusedAgentId={focusedAgentId}
            view={chatView}
            onViewChange={setChatView}
            onClearFocus={() => focusedAgentId && setFocusedAgentId(focusedAgentId)}
            onRefresh={() => void load(teamId)}
            onSendMessage={sendMessage}
            workspacePath={team.workspace_path}
          />
        </div>

        {/* Canvas：团队面板（常驻标签）与团队工作空间文件共用同一面板；
            AnimatePresence 包住使关闭时 exit 生效（ADR-015 D4） */}
        <AnimatePresence>
          {isCanvasOpen && (
            <CanvasView
              workspacePath={team.workspace_path}
              width={canvasWidth}
              setWidth={setCanvasWidth}
              showHomeTools={false}
            />
          )}
        </AnimatePresence>
      </div>
    </motion.div>
  );
}
