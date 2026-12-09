// 智能体团队详情单一状态（team / messages / tasks / consensus / runtime / logs）。
//
// 组件只负责渲染与用户交互；WS 事件经 teamEventReducer 纯函数归约后写入本 store，
// 异步补数（任务板刷新 / 丢帧全量重载）由 store 层发起，消除详情组件内十余个
// useState 与 ~200 行内联事件分派。

import { create } from "zustand";
import { agentTeamsApi } from "../api/agentTeams";
import { toMessages } from "./messageProjection";
import { useTeamRuntimeStore } from "./teamRuntimeStore";
import { useToastStore } from "./toastStore";
import {
  applyTeamNotice,
  initialTeamDetailState,
  type TeamDetailState,
  type TeamNotice,
  type TeamNoticeEffect,
} from "./teamEventReducer";

interface TeamDetailStore extends TeamDetailState {
  /** 当前加载的团队 ID（防止切换团队时旧请求回写）。 */
  teamId: string | null;

  /** 全量加载（详情 + 消息 + 任务 + 共识）。 */
  load: (teamId: string) => Promise<void>;
  /** 刷新任务板与共识（成员执行 TeamTask* / Consensus* 后调用）。 */
  refreshTasksAndConsensus: () => Promise<void>;
  /** 归约一条团队 WS notice（并按需执行补数副作用）。 */
  applyNotice: (notice: TeamNotice) => void;
  /** 启动团队（乐观更新 Header 徽标与侧栏状态）。 */
  start: () => Promise<void>;
  /** 停止团队（等待 WS 确认后复位按钮态）。 */
  stop: () => Promise<void>;
  /** 用户消息：运行中注入干预；停止态发送任务消息（后端按 mention 定向自动启动）。 */
  sendMessage: (text: string) => Promise<void>;
}

/** 运行状态写入运行态 store（侧栏/列表实时快照）。 */
function syncRuntimeStatus(teamId: string, status: string) {
  useTeamRuntimeStore.getState().setRuntimeStatus(teamId, status);
}

export const useTeamDetailStore = create<TeamDetailStore>()((set, get) => {
  /** 执行 reducer 返回的异步补数副作用。 */
  const runEffects = (effects: TeamNoticeEffect[]) => {
    const teamId = get().teamId;
    if (!teamId) return;
    for (const effect of effects) {
      switch (effect) {
        case "refresh_tasks":
          void get().refreshTasksAndConsensus();
          break;
        case "resync_load":
          void get().load(teamId);
          break;
      }
    }
  };

  return {
    ...initialTeamDetailState,
    teamId: null,

    load: async (teamId) => {
      set({ ...initialTeamDetailState, teamId, isLoading: true });
      try {
        const [t, msgs, tasks, cons] = await Promise.all([
          agentTeamsApi.get(teamId),
          agentTeamsApi.getMessages(teamId),
          agentTeamsApi.getTasks(teamId),
          agentTeamsApi.getConsensus(teamId),
        ]);
        if (get().teamId !== teamId) return;
        // 运行中且存在未参与成员（定向启动遗留 phase）→ 初始化活跃名单。
        const configs = t.agent_configs ?? [];
        const hasInactive = configs.some((c) => c.phase === "inactive");
        set({
          team: t,
          messages: toMessages(msgs),
          teamPlan: tasks.plan,
          taskBoard: tasks.tasks,
          consensus: cons,
          isRunning: t.status === "running",
          isLoading: false,
          currentTurn: t.turn ?? 0,
          activeMemberIds:
            t.status === "running" && hasInactive
              ? configs.filter((c) => c.phase !== "inactive").map((c) => c.agent_id)
              : null,
        });
      } catch (err) {
        if (get().teamId !== teamId) return;
        set({ isLoading: false });
        useToastStore.getState().addToast("error", "加载失败", String(err));
      }
    },

    refreshTasksAndConsensus: async () => {
      const teamId = get().teamId;
      if (!teamId) return;
      try {
        const [tasks, cons] = await Promise.all([
          agentTeamsApi.getTasks(teamId),
          agentTeamsApi.getConsensus(teamId),
        ]);
        if (get().teamId !== teamId) return;
        set({ teamPlan: tasks.plan, taskBoard: tasks.tasks, consensus: cons });
      } catch {
        /* 忽略刷新失败 */
      }
    },

    applyNotice: (notice) => {
      const teamId = get().teamId;
      const result = applyTeamNotice(get(), notice);
      set(result.state);
      // TeamStatus 广播同步运行状态快照（侧栏/列表读取）。
      if (notice.kind === "TeamStatus" && teamId) {
        const status = result.state.team?.status;
        if (status) syncRuntimeStatus(teamId, status);
      }
      runEffects(result.effects);
    },

    start: async () => {
      const teamId = get().teamId;
      if (!teamId) return;
      set((state) => ({
        isRunning: true,
        logs: [...state.logs, ">>> 正在初始化智能体团队环境..."],
      }));
      try {
        await agentTeamsApi.start(teamId);
        syncRuntimeStatus(teamId, "running");
        set((state) => ({
          team: state.team ? { ...state.team, status: "running" } : state.team,
        }));
        useToastStore
          .getState()
          .addToast("info", "启动团队", "正在启动智能体团队，请关注控制台输出。");
      } catch (err) {
        set({ isRunning: false });
        useToastStore.getState().addToast("error", "启动失败", String(err));
      }
    },

    stop: async () => {
      const teamId = get().teamId;
      if (!teamId || get().isStopping) return;
      set((state) => ({
        isStopping: true,
        isRunning: false,
        logs: [...state.logs, ">>> 正在停止智能体团队..."],
      }));
      try {
        await agentTeamsApi.stop(teamId);
        useToastStore
          .getState()
          .addToast("info", "停止指令已发送", "正在终止后台任务，请稍候。");
      } catch (err) {
        set({ isStopping: false, isRunning: true });
        useToastStore.getState().addToast("error", "停止失败", String(err));
      }
    },

    sendMessage: async (text) => {
      const teamId = get().teamId;
      if (!teamId) return;
      const isRunning = get().isRunning;
      try {
        await agentTeamsApi.sendMessage(teamId, text);
        // 回显统一由后端 `team_user_message` 广播驱动（运行中与停止态同构，
        // 恰好一次），此处不做乐观写入，避免广播 + 乐观双写重复。
        set((state) => ({
          logs: [
            ...state.logs,
            isRunning ? ">>> 已发送消息（插话投递）" : ">>> 已发送消息（自动启动团队）",
          ],
        }));
      } catch (err) {
        useToastStore.getState().addToast("error", "发送失败", String(err));
      }
    },
  };
});
