import { AnimatePresence, motion } from "framer-motion";
import { ChatView } from "../components/chat/ChatView";
import { AgentSquareView } from "../components/agent/AgentSquareView";
import { SettingsView } from "../components/settings/SettingsView";
import { TasksView } from "../components/tasks/TasksView";
import { CreativeCanvasView } from "../components/creative/CreativeCanvasView";
import { PluginCenterView } from "../components/plugins/PluginCenterView";
import { OrchestrationView } from "../components/orchestration/OrchestrationView";
import { AgentTeamView } from "../components/agent-team/AgentTeamView";
import { GroupChatView } from "../components/group/GroupChatView";
import { TrajectoryView } from "../components/trajectory/TrajectoryView";
import { ButlerChatView } from "../components/butler/ButlerChatView";
import { VIEW_ENTER } from "../constants/motion";
import { View, SettingsTab } from "../types/ui";

interface AppRoutesProps {
  currentView: View;
  canvasWidth: number;
  setCanvasWidth: (width: number) => void;
  settingsActiveTab: SettingsTab;
  isSidebarCollapsed?: boolean;
  onToggleSidebar?: () => void;
}

/** 视图级进场参数（ADR-015 D5：只补覆盖、不改手感）：opacity + 6px 上移，0.2s ease-out。
 *  统一在路由层包裹，各视图根元素不再各自维护进场，避免新增视图漏配。 */
const VIEW_MOTION = {
  initial: { opacity: 0, y: 6 },
  animate: { opacity: 1, y: 0 },
  transition: VIEW_ENTER,
} as const;

export function AppRoutes({ currentView, canvasWidth, setCanvasWidth, settingsActiveTab, isSidebarCollapsed, onToggleSidebar }: AppRoutesProps) {
  return (
    // 不使用 `mode="wait"`：旧视图先播完退出动画才挂新视图，切到设置（尤其首次
    // 点「个人中心」）会出现约 0.8s 空白（UX 报告 P2-2）。默认模式并行切换，
    // 视图只声明进场不声明退场，旧视图即时卸载、新视图淡入，无空白帧。
    <AnimatePresence>
      {currentView === "chat" && (
        <motion.div key="chat" className="h-full w-full" {...VIEW_MOTION}>
          <ChatView
            canvasWidth={canvasWidth}
            setCanvasWidth={setCanvasWidth}
          />
        </motion.div>
      )}
      {currentView === "agent_square" && (
        <motion.div key="agent_square" className="h-full w-full" {...VIEW_MOTION}>
          <AgentSquareView />
        </motion.div>
      )}
      {currentView === "orchestration" && (
        <motion.div key="orchestration" className="h-full w-full" {...VIEW_MOTION}>
          <OrchestrationView
            isSidebarCollapsed={isSidebarCollapsed}
            onToggleSidebar={onToggleSidebar}
          />
        </motion.div>
      )}
      {currentView === "creative_canvas" && (
        <motion.div key="creative_canvas" className="h-full w-full" {...VIEW_MOTION}>
          <CreativeCanvasView />
        </motion.div>
      )}
      {currentView === "tasks" && (
        <motion.div key="tasks" className="h-full w-full" {...VIEW_MOTION}>
          <TasksView />
        </motion.div>
      )}
      {currentView === "plugins" && (
        <motion.div key="plugins" className="h-full w-full" {...VIEW_MOTION}>
          <PluginCenterView />
        </motion.div>
      )}
      {currentView === "agent_team" && (
        <motion.div key="agent_team" className="h-full w-full" {...VIEW_MOTION}>
          <AgentTeamView />
        </motion.div>
      )}
      {currentView === "group_chat" && (
        <motion.div key="group_chat" className="h-full w-full" {...VIEW_MOTION}>
          <GroupChatView />
        </motion.div>
      )}
      {currentView === "trajectory" && (
        <motion.div key="trajectory" className="h-full w-full" {...VIEW_MOTION}>
          <TrajectoryView
            isSidebarCollapsed={isSidebarCollapsed}
            onToggleSidebar={onToggleSidebar}
          />
        </motion.div>
      )}
      {currentView === "butler" && (
        <motion.div key="butler" className="h-full w-full" {...VIEW_MOTION}>
          <ButlerChatView />
        </motion.div>
      )}
      {currentView === "settings" && (
        <motion.div key="settings" className="h-full w-full" {...VIEW_MOTION}>
          <SettingsView activeTab={settingsActiveTab} />
        </motion.div>
      )}
    </AnimatePresence>
  );
}
