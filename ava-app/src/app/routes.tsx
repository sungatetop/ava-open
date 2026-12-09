import { AnimatePresence } from "framer-motion";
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
import { View, SettingsTab } from "../types/ui";

interface AppRoutesProps {
  currentView: View;
  canvasWidth: number;
  setCanvasWidth: (width: number) => void;
  settingsActiveTab: SettingsTab;
  isSidebarCollapsed?: boolean;
  onToggleSidebar?: () => void;
}

export function AppRoutes({ currentView, canvasWidth, setCanvasWidth, settingsActiveTab, isSidebarCollapsed, onToggleSidebar }: AppRoutesProps) {
  return (
    // 不使用 `mode="wait"`：旧视图先播完退出动画才挂新视图，切到设置（尤其首次
    // 点「个人中心」）会出现约 0.8s 空白（UX 报告 P2-2）。默认模式并行切换，
    // 有退出动画的视图照常淡出，无退出动画的视图即时卸载。
    <AnimatePresence>
      {currentView === "chat" && (
        <ChatView
          key="chat"
          canvasWidth={canvasWidth}
          setCanvasWidth={setCanvasWidth}
        />
      )}
      {currentView === "agent_square" && <AgentSquareView key="agent_square" />}
      {currentView === "orchestration" && (
        <OrchestrationView
          key="orchestration"
          isSidebarCollapsed={isSidebarCollapsed}
          onToggleSidebar={onToggleSidebar}
        />
      )}
      {currentView === "creative_canvas" && <CreativeCanvasView key="creative_canvas" />}
      {currentView === "tasks" && <TasksView key="tasks" />}
      {currentView === "plugins" && <PluginCenterView key="plugins" />}
      {currentView === "agent_team" && <AgentTeamView key="agent_team" />}
      {currentView === "group_chat" && <GroupChatView key="group_chat" />}
      {currentView === "trajectory" && (
        <TrajectoryView
          key="trajectory"
          isSidebarCollapsed={isSidebarCollapsed}
          onToggleSidebar={onToggleSidebar}
        />
      )}
      {currentView === "butler" && <ButlerChatView key="butler" />}
      {currentView === "settings" && (
        <SettingsView key="settings" activeTab={settingsActiveTab} />
      )}
    </AnimatePresence>
  );
}
