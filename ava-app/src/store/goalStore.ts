import { create } from "zustand";
import { goalApi } from "../api/goal";
import type { GoalCommand, GoalState } from "../types/goal";

interface GoalStore {
  goal: GoalState | null;
  loading: boolean;
  /** 当前 goal 所属会话（切换会话时重载，goal 按会话隔离）。 */
  sessionId: string | null;
  load: (sessionId?: string | null) => Promise<void>;
  setGoal: (objective: string, tokenBudget?: number, sessionId?: string | null) => Promise<void>;
  editGoal: (objective: string, tokenBudget?: number, sessionId?: string | null) => Promise<void>;
  transition: (command: GoalCommand, sessionId?: string | null) => Promise<void>;
  clear: (sessionId?: string | null) => Promise<void>;
}

/** 当前工作区目标状态（来自 /v1/goal，按会话隔离）。 */
export const useGoalStore = create<GoalStore>((set) => ({
  goal: null,
  loading: false,
  sessionId: null,
  load: async (sessionId) => {
    set({ loading: true, sessionId: sessionId ?? null });
    try {
      const res = await goalApi.get(sessionId);
      set({ goal: res.goal });
    } catch (err) {
      console.error("[goal] load 失败:", err);
    } finally {
      set({ loading: false });
    }
  },
  setGoal: async (objective, tokenBudget, sessionId) => {
    const res = await goalApi.set(objective, tokenBudget, sessionId);
    set({ goal: res.goal, sessionId: sessionId ?? null });
  },
  editGoal: async (objective, tokenBudget, sessionId) => {
    // 编辑现有目标：保留状态与计账（tokens/turns/耗时）。
    const res = await goalApi.edit(objective, tokenBudget, sessionId);
    set({ goal: res.goal, sessionId: sessionId ?? null });
  },
  transition: async (command, sessionId) => {
    const res = await goalApi.command(command, sessionId);
    set({ goal: res.goal, sessionId: sessionId ?? null });
  },
  clear: async (sessionId) => {
    await goalApi.clear(sessionId);
    set({ goal: null, sessionId: sessionId ?? null });
  },
}));
