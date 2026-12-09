import { create } from "zustand";
import { SettingsTab, View } from "../types/ui";

interface AppViewState {
  currentView: View;
  setCurrentView: (view: View) => void;
  // 轨迹视图 → 聊天视图跳转目标：写入后切回 chat，MessageList 消费后清空。
  pendingTurnJump: number | null;
  /** 从轨迹视图定位到聊天对应轮次（写入目标 + 切回 chat 视图）。 */
  jumpToTurn: (index: number) => void;
  clearTurnJump: () => void;
  // 智能体团队：当前选中团队 id
  selectedTeamId: string | null;
  openTeamSession: (teamId: string) => void;
  closeTeamSession: () => void;
  // 同事群聊：当前选中群 id（跨实例群聊视图）
  selectedGroupId: string | null;
  openGroupSession: (groupId: string) => void;
  closeGroupSession: () => void;
  // 通知中心 ava://settings/<tab> 跳转：挂起目标 tab，App.tsx 消费后清空。
  pendingSettingsTab: SettingsTab | null;
  openSettingsTab: (tab: SettingsTab) => void;
  clearPendingSettingsTab: () => void;
}

export const useAppViewStore = create<AppViewState>((set) => ({
  currentView: "chat",
  setCurrentView: (currentView) => set({ currentView }),
  pendingTurnJump: null,
  jumpToTurn: (index) => set({ pendingTurnJump: index, currentView: "chat" }),
  clearTurnJump: () => set({ pendingTurnJump: null }),
  selectedTeamId: null,
  openTeamSession: (teamId) =>
    set({ currentView: "agent_team", selectedTeamId: teamId }),
  closeTeamSession: () => set({ selectedTeamId: null }),
  selectedGroupId: null,
  openGroupSession: (groupId) =>
    set({ currentView: "group_chat", selectedGroupId: groupId }),
  closeGroupSession: () => set({ selectedGroupId: null }),
  pendingSettingsTab: null,
  openSettingsTab: (pendingSettingsTab) =>
    set({ pendingSettingsTab, currentView: "settings" }),
  clearPendingSettingsTab: () => set({ pendingSettingsTab: null }),
}));
