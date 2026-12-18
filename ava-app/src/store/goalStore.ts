import { create } from "zustand";
import { goalApi } from "../api/goal";
import type { GoalCommand, GoalRef, GoalSnapshot } from "../types/goal";

interface GoalStore {
  goal: GoalSnapshot | null;
  /** 当前快照的 CAS 引用（随每次响应更新；命令回传即乐观并发锚点）。 */
  ref: GoalRef | null;
  loading: boolean;
  /** 当前 goal 所属会话（切换会话时重载，goal 按会话隔离）。 */
  sessionId: string | null;
  load: (sessionId?: string | null) => Promise<void>;
  setGoal: (
    objective: string,
    sessionId?: string | null,
    maxGoalRounds?: number,
  ) => Promise<void>;
  editGoal: (objective: string, sessionId?: string | null) => Promise<void>;
  transition: (command: GoalCommand, sessionId?: string | null) => Promise<void>;
  clear: (sessionId?: string | null) => Promise<void>;
}

/** 当前会话的目标状态（来自 /v1/goal，权威 = 会话 transcript 事件流）。 */
export const useGoalStore = create<GoalStore>((set, get) => ({
  goal: null,
  ref: null,
  loading: false,
  sessionId: null,
  load: async (sessionId) => {
    // 无会话时不发请求（后端要求 session_id，缺失即 400）；直接回到空态。
    if (!sessionId) {
      set({ goal: null, ref: null, loading: false, sessionId: null });
      return;
    }
    set({ loading: true, sessionId });
    try {
      const res = await goalApi.get(sessionId);
      set({ goal: res.goal, ref: res.ref });
    } catch (err) {
      console.error("[goal] load 失败:", err);
    } finally {
      set({ loading: false });
    }
  },
  setGoal: async (objective, sessionId, maxGoalRounds) => {
    // create 仅对「无目标 / 已完成目标」放行；活跃目标 409 → 由 conflictHint 指引改用编辑。
    const res = await conflictHint(
      () => goalApi.set(objective, maxGoalRounds, get().ref, sessionId),
      sessionId,
    );
    set({ goal: res.goal, ref: res.ref, sessionId: sessionId ?? null });
  },
  editGoal: async (objective, sessionId) => {
    // 编辑现有目标：保留相位与轮次（complete 相位被服务端拒绝）。
    const res = await conflictHint(
      () => goalApi.edit(objective, get().ref, sessionId),
      sessionId,
    );
    set({ goal: res.goal, ref: res.ref, sessionId: sessionId ?? null });
  },
  transition: async (command, sessionId) => {
    const res = await conflictHint(
      () => goalApi.command(command, get().ref, sessionId),
      sessionId,
    );
    set({ goal: res.goal, ref: res.ref, sessionId: sessionId ?? null });
  },
  clear: async (sessionId) => {
    await conflictHint(() => goalApi.clear(get().ref, sessionId), sessionId);
    set({ goal: null, ref: null, sessionId: sessionId ?? null });
  },
}));

/**
 * 命令包装：409（并发修改 / 迁移被拒）与 404（目标已消失）后重读权威快照，
 * 并把服务端文案转成带指引的错误抛出（GoalBar / `/goal` 直接展示）。
 */
async function conflictHint<T>(run: () => Promise<T>, sessionId?: string | null): Promise<T> {
  try {
    return await run();
  } catch (err) {
    const status = (err as { status?: number }).status;
    if (status === 409 || status === 404) {
      await useGoalStore.getState().load(sessionId);
    }
    const detail = err instanceof Error ? err.message : String(err);
    if (status === 409) {
      throw new Error(`${detail}（已同步最新目标，请重试）`);
    }
    if (status === 404) {
      throw new Error(`${detail}（目标已不存在，已同步）`);
    }
    throw err instanceof Error ? err : new Error(detail);
  }
}
