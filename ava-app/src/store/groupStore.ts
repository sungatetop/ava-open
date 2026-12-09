// 同事群聊状态（多实例群聊；数据来自 ava-server /v1/groups 群镜像）。
// 实时事件经 /ws/events 全局流分发（见 chatStore initGlobalEvents → handleEvent）。
import { create } from "zustand";
import { groupsApi } from "../api/groups";
import { useToastStore } from "./toastStore";
import { useAppViewStore } from "./appViewStore";
import type { Group, GroupAttachment, GroupFile, GroupMessage } from "../types/group";

/** 群内响应中的智能体（占位可视化用）。 */
export interface RespondingAgent {
  agentId: string;
  agentName: string;
}

/** 群列表兜底轮询间隔（ms）：WS 断链/外部变更时的收敛周期。 */
const FALLBACK_REFRESH_INTERVAL_MS = 60_000;

interface GroupState {
  groups: Group[];
  loading: boolean;
  /** 群列表加载失败原因（非空 = 侧栏展示「服务未就绪」引导态而非错误卡片）。 */
  loadError: string | null;
  currentGroupId: string | null;
  /** 当前打开群的消息流（时间升序）。 */
  messages: GroupMessage[];
  /** 当前打开群的资源区文件（侧面板展示）。 */
  files: GroupFile[];
  filesLoading: boolean;
  /** 各群响应中的智能体（`group.agent_typing` 事件驱动；临时状态，不持久化）。 */
  respondingAgents: Record<string, RespondingAgent[]>;
  loadGroups: () => Promise<void>;
  /** 启动群列表兜底刷新（focus / 可见性恢复 / 定时轮询；幂等，应用生命周期一次）。 */
  startFallbackRefresh: () => void;
  /** 追加成员（群主邀请；成功后以返回镜像更新群列表）。 */
  addMembers: (groupId: string, memberInstanceIds: string[]) => Promise<void>;
  /** 打开群聊视图：拉取消息 + 标记已读 + 拉取群文件。 */
  openGroup: (groupId: string) => Promise<void>;
  closeGroup: () => void;
  send: (content: string, mentions?: string[], attachments?: GroupAttachment[]) => Promise<void>;
  accept: (groupId: string) => Promise<void>;
  decline: (groupId: string) => Promise<void>;
  leave: (groupId: string) => Promise<void>;
  dissolve: (groupId: string) => Promise<void>;
  setPolicy: (groupId: string, policy: string) => Promise<void>;
  loadFiles: (groupId: string) => Promise<void>;
  uploadFile: (groupId: string, file: globalThis.File) => Promise<void>;
  downloadFile: (groupId: string, path: string, name: string) => Promise<void>;
  /** 处理 /ws/events 全局事件（`group_*` 前缀）。 */
  handleEvent: (event: { type?: string } & Record<string, unknown>) => void;
}

export const useGroupStore = create<GroupState>((set, get) => {
  /** 后台刷新群列表（不阻塞事件流；失败静默，保留旧快照）。 */
  const refreshGroups = () => {
    groupsApi
      .list()
      .then(({ groups }) => set({ groups }))
      .catch(() => {});
  };

  // UX 报告缺陷 D2：群列表兜底刷新。实时收敛依赖 /ws/events 的 group_event，
  // WS 断链或外部（REST/他实例）变更时侧栏会陈旧——以 focus / 可见性恢复 /
  // 定时轮询三路兜底重拉。模块级标记保证幂等（StrictMode 双挂载不重复注册）。
  let fallbackRefreshStarted = false;

  // UX 报告缺陷 D9：openGroup 三连请求（messages/markRead/files）×2——
  // 同群的进行中 open 复用同一 Promise，双挂载/双入口/快速重复触发不再重复发请求。
  const inflightOpens = new Map<string, Promise<void>>();

  return {
    groups: [],
    loading: false,
    loadError: null,
    currentGroupId: null,
    messages: [],
    files: [],
    filesLoading: false,
    respondingAgents: {},

    loadGroups: async () => {
      set({ loading: true });
      try {
        const { groups } = await groupsApi.list();
        set({ groups, loadError: null });
      } catch (err) {
        // UX 报告缺陷⑪：广场服务未连接（503 square not enabled）时弹错误卡片
        // 对新用户是噪音——改为记录失败态，由侧栏渲染「服务未就绪」引导页。
        set({ loadError: String(err) });
      } finally {
        set({ loading: false });
      }
    },

    startFallbackRefresh: () => {
      if (fallbackRefreshStarted || typeof window === "undefined") return;
      fallbackRefreshStarted = true;
      // 窗口重新聚焦 / 标签页切回可见时重拉。
      window.addEventListener("focus", refreshGroups);
      document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "visible") refreshGroups();
      });
      // 定时兜底（60s）：覆盖长时间驻留且无交互的场景。
      window.setInterval(refreshGroups, FALLBACK_REFRESH_INTERVAL_MS);
    },

    addMembers: async (groupId, memberInstanceIds) => {
      try {
        const { group } = await groupsApi.addMembers(groupId, memberInstanceIds);
        set((s) => ({ groups: s.groups.map((g) => (g.id === groupId ? group : g)) }));
        useToastStore
          .getState()
          .addToast("success", "邀请已发送", `已向 ${memberInstanceIds.length} 个实例发出入群邀请`);
      } catch (err) {
        useToastStore.getState().addToast("error", "邀请失败", String(err));
        // 向调用方抛出：Modal 保持打开以便修正选择（错误已 toast，不静默）。
        throw err;
      }
    },

    openGroup: (groupId) => {
      // 同群已有进行中的 open：直接复用，避免重复三连请求（UX 缺陷 D9）。
      const pending = inflightOpens.get(groupId);
      if (pending) return pending;
      const flight = (async () => {
        // 打开时清空该群残留的响应中占位（临时事件不持久化，避免陈旧指示）。
        set((s) => ({
          currentGroupId: groupId,
          messages: [],
          files: [],
          respondingAgents: { ...s.respondingAgents, [groupId]: [] },
        }));
        try {
          const [{ messages }, { group }] = await Promise.all([
            groupsApi.messages(groupId, 100),
            groupsApi.markRead(groupId),
          ]);
          set((s) =>
            s.currentGroupId === groupId
              ? { messages, groups: s.groups.map((g) => (g.id === groupId ? group : g)) }
              : {},
          );
        } catch (err) {
          // 群已被退出/解散（本地操作或远端广播，接口 404）：视图失效属预期流转，
          // 静默关闭并清空选中态，不弹「打开群聊失败」错误 toast（UX 缺陷 D1）。
          if ((err as { status?: number }).status === 404) {
            get().closeGroup();
            useAppViewStore.getState().closeGroupSession();
            return;
          }
          useToastStore.getState().addToast("error", "打开群聊失败", String(err));
        }
        // 群文件独立加载（失败不阻塞消息流）。
        void get().loadFiles(groupId);
      })().finally(() => inflightOpens.delete(groupId));
      inflightOpens.set(groupId, flight);
      return flight;
    },

    closeGroup: () => set({ currentGroupId: null, messages: [], files: [] }),

    send: async (content, mentions = [], attachments) => {
      const groupId = get().currentGroupId;
      // 纯附件发送（content 为兜底正文行）合法；两者皆空才拦截。
      if (!groupId || (!content.trim() && !attachments?.length)) return;
      try {
        const { message } = await groupsApi.send(groupId, content, mentions, undefined, attachments);
        // 本地乐观追加（回环事件按 id 去重，不会重复）。
        set((s) =>
          s.currentGroupId === groupId && !s.messages.some((m) => m.id === message.id)
            ? { messages: [...s.messages, message] }
            : {},
        );
      } catch (err) {
        useToastStore.getState().addToast("error", "发送失败", String(err));
      }
    },

    accept: async (groupId) => {
      try {
        const { group } = await groupsApi.accept(groupId);
        set((s) => ({ groups: s.groups.map((g) => (g.id === groupId ? group : g)) }));
        useToastStore.getState().addToast("success", "已加入群聊", group.name);
        await get().openGroup(groupId);
      } catch (err) {
        useToastStore.getState().addToast("error", "加入群聊失败", String(err));
      }
    },

    decline: async (groupId) => {
      try {
        await groupsApi.decline(groupId);
        set((s) => ({
          groups: s.groups.filter((g) => g.id !== groupId),
          currentGroupId: s.currentGroupId === groupId ? null : s.currentGroupId,
          messages: s.currentGroupId === groupId ? [] : s.messages,
        }));
        // 同 leave/dissolve：拒绝后清空选中态，避免对已移除的群重发 openGroup。
        useAppViewStore.getState().closeGroupSession();
        useToastStore.getState().addToast("info", "已拒绝邀请", "");
      } catch (err) {
        useToastStore.getState().addToast("error", "操作失败", String(err));
      }
    },

    leave: async (groupId) => {
      try {
        await groupsApi.leave(groupId);
        set((s) => ({
          groups: s.groups.filter((g) => g.id !== groupId),
          currentGroupId: s.currentGroupId === groupId ? null : s.currentGroupId,
          messages: s.currentGroupId === groupId ? [] : s.messages,
        }));
        // 清空群视图选中态，避免自愈 effect 对已退出的群重发 openGroup（UX 缺陷 D1）。
        useAppViewStore.getState().closeGroupSession();
        useToastStore.getState().addToast("info", "已退出群聊", "");
      } catch (err) {
        useToastStore.getState().addToast("error", "退出失败", String(err));
      }
    },

    dissolve: async (groupId) => {
      try {
        await groupsApi.dissolve(groupId);
        set((s) => ({
          groups: s.groups.filter((g) => g.id !== groupId),
          currentGroupId: s.currentGroupId === groupId ? null : s.currentGroupId,
          messages: s.currentGroupId === groupId ? [] : s.messages,
        }));
        // 清空群视图选中态，避免自愈 effect 对已解散的群重发 openGroup（UX 缺陷 D1）。
        useAppViewStore.getState().closeGroupSession();
        useToastStore.getState().addToast("info", "群聊已解散", "");
      } catch (err) {
        useToastStore.getState().addToast("error", "解散失败", String(err));
      }
    },

    setPolicy: async (groupId, policy) => {
      try {
        const { group } = await groupsApi.setPolicy(groupId, policy);
        set((s) => ({ groups: s.groups.map((g) => (g.id === groupId ? group : g)) }));
      } catch (err) {
        useToastStore.getState().addToast("error", "设置失败", String(err));
      }
    },

    loadFiles: async (groupId) => {
      set({ filesLoading: true });
      try {
        const { files } = await groupsApi.files(groupId);
        set((s) =>
          s.currentGroupId === groupId ? { files } : {},
        );
      } catch {
        // 群文件拉取失败静默（面板展示空态），避免噪音 toast。
        set((s) => (s.currentGroupId === groupId ? { files: [] } : {}));
      } finally {
        set({ filesLoading: false });
      }
    },

    uploadFile: async (groupId, file) => {
      try {
        await groupsApi.uploadFile(groupId, file);
        useToastStore.getState().addToast("success", "文件已上传", file.name);
        await get().loadFiles(groupId);
      } catch (err) {
        useToastStore.getState().addToast("error", "上传失败", String(err));
      }
    },

    downloadFile: async (groupId, path, name) => {
      try {
        await groupsApi.downloadFile(groupId, path, name);
      } catch (err) {
        useToastStore.getState().addToast("error", "下载失败", String(err));
      }
    },

    handleEvent: (event) => {
      const type = event.type;
      if (type === "group_message") {
        const groupId = event.group_id as string | undefined;
        const message = event.message as GroupMessage | undefined;
        if (!groupId || !message?.id) return;
        const state = get();
        // 当前打开的群：追加消息（去重）+ 标记已读。
        if (state.currentGroupId === groupId) {
          set((s) =>
            s.messages.some((m) => m.id === message.id)
              ? {}
              : { messages: [...s.messages, message] },
          );
          void groupsApi.markRead(groupId).catch(() => {});
          return;
        }
        // 非当前群：未读计数 + toast。
        set((s) => ({
          groups: s.groups.map((g) =>
            g.id === groupId
              ? { ...g, unread: (g.unread ?? 0) + 1 }
              : g,
          ),
        }));
        const group = state.groups.find((g) => g.id === groupId);
        useToastStore
          .getState()
          .addToast("info", "同事群聊新消息", `${group?.name ?? "群聊"} · ${message.sender_name ?? ""}`);
        return;
      }
      if (type === "group_invitation") {
        refreshGroups();
        const group = event.group as Group | undefined;
        useToastStore
          .getState()
          .addToast("info", "收到群聊邀请", group?.name ? `「${group.name}」邀请你加入` : "");
        return;
      }
      if (type === "group_event") {
        // 成员变动 / 解散 / 群文件变动：解散时若正打开该群则关闭视图；
        // 文件变动时正打开该群则刷新资源区列表（上传经总线事件广播到各成员实例）；
        // 响应中事件维护智能体占位可视化（typing=true 增，false 除）。
        const groupId = event.group_id as string | undefined;
        const eventType = event.event_type as string | undefined;
        if (eventType === "group.dissolved" && groupId === get().currentGroupId) {
          get().closeGroup();
        }
        if (eventType === "group.files_changed" && groupId === get().currentGroupId) {
          void get().loadFiles(groupId);
        }
        if (eventType === "group.agent_typing" && groupId) {
          const payload = event.payload as
            | { agent_id?: string; agent_name?: string; typing?: boolean }
            | undefined;
          const agentId = payload?.agent_id;
          if (agentId) {
            set((s) => {
              const list = s.respondingAgents[groupId] ?? [];
              const next = payload?.typing
                ? list.some((a) => a.agentId === agentId)
                  ? list
                  : [...list, { agentId, agentName: payload?.agent_name || agentId }]
                : list.filter((a) => a.agentId !== agentId);
              return { respondingAgents: { ...s.respondingAgents, [groupId]: next } };
            });
          }
        }
        refreshGroups();
        return;
      }
      if (type === "groups_changed") {
        refreshGroups();
      }
    },
  };
});
