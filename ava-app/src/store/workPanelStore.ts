// 会话工作面板 UI 状态：激活 Tab（持久化）。
// 面板已并入 Canvas 标签（展开/宽度由 Canvas 负责），本 store 仅承载纯 UI 状态；
// 面板数据从 chatStore.messages / todos 实时派生，不在此持有业务数据。
import { create } from "zustand";

export type WorkPanelTab = "links" | "generated";

const ACTIVE_TAB_KEY = "ava.workPanel.activeTab";

function loadActiveTab(): WorkPanelTab {
  try {
    const v = localStorage.getItem(ACTIVE_TAB_KEY);
    return v === "generated" ? v : "links";
  } catch {
    return "links";
  }
}

interface WorkPanelState {
  activeTab: WorkPanelTab;
  setActiveTab: (tab: WorkPanelTab) => void;
}

export const useWorkPanelStore = create<WorkPanelState>((set) => ({
  activeTab: loadActiveTab(),

  setActiveTab: (tab) => {
    set({ activeTab: tab });
    try {
      localStorage.setItem(ACTIVE_TAB_KEY, tab);
    } catch {
      /* ignore */
    }
  },
}));
