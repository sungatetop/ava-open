// 团队运行时跨视图快照（不持久化）：详情页 WS 写入，卡片列表 / 侧栏读取。
//
// 与 `agentTeamStore`（布局/折叠/筛选等 UI 偏好，persist）分离：运行态来自后端
// 推送，语义上属于「事实」而非「偏好」，重启后不得从 localStorage 恢复旧状态。

import { create } from "zustand";

interface TeamRuntimeState {
  /** 团队运行状态实时快照（teamId → 后端状态值）。 */
  runtimeStatus: Record<string, string>;
  /** 团队集合变更信号（删除等跨视图操作后 bump；各列表订阅后重载）。 */
  teamsVersion: number;
  setRuntimeStatus: (teamId: string, status: string) => void;
  notifyTeamsChanged: () => void;
}

export const useTeamRuntimeStore = create<TeamRuntimeState>()((set) => ({
  runtimeStatus: {},
  teamsVersion: 0,

  setRuntimeStatus: (teamId, status) =>
    set((state) =>
      state.runtimeStatus[teamId] === status
        ? state
        : { runtimeStatus: { ...state.runtimeStatus, [teamId]: status } },
    ),

  notifyTeamsChanged: () => set((state) => ({ teamsVersion: state.teamsVersion + 1 })),
}));
