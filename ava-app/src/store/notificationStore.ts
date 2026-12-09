// 消息通知中心状态（zustand，按领域拆分）。
// 实时事件经 /ws/events 全局流分发（见 chatStore initGlobalEvents 的
// notification.created / notification.revoked 分支）；HTTP 经 /v1/notifications 代理。
// WS 与 HTTP 可能双路同时到达，upsert 按 id 去重（设计文档 §5.3）。
import { create } from "zustand";
import { notificationsApi } from "../api/notifications";
import type { NotificationItem } from "../types/notification";

/** 单次增量拉取条数上限（对齐设计文档 §5.3 的 limit=50）。 */
const PULL_LIMIT = 50;

interface NotificationState {
  /** 通知列表（published_at 降序）。 */
  items: NotificationItem[];
  /** 未读数（以服务端权威计数为准，WS/HTTP 双路更新）。 */
  unread: number;
  /** 增量拉取游标（已同步的最大 published_at，Unix 秒；对齐 §5.3 用 published_at 而非 created_at）。 */
  syncSince: number | null;
  /** 企业通知不可用（个人账号）：首次 400 后置位，后续 WS 重连等触发的 pull 直接跳过，
   *  避免对个人账号持续 400 轮询（UX 报告 P1-2）。 */
  disabled: boolean;
  /** 新增/更新一条通知（按 id 去重，重排到时间位）。 */
  upsert: (item: NotificationItem) => void;
  /** 移除一条通知（撤回；未读条目连带扣减未读数）。 */
  remove: (id: string) => void;
  /** 直接设置未读数（下限 0）。 */
  setUnread: (n: number) => void;
  /** 标记单条已读：乐观更新 + API 回填（失败回滚）。 */
  markRead: (id: string) => Promise<void>;
  /** 全部标记已读：乐观清零 + API 回填（失败重拉纠偏）。 */
  markAllRead: () => Promise<void>;
  /** 以 syncSince 为游标增量拉取（启动与 WS 重连成功后各调一次）。 */
  pull: () => Promise<void>;
}

export const useNotificationStore = create<NotificationState>((set, get) => ({
  items: [],
  unread: 0,
  syncSince: null,
  disabled: false,

  upsert: (item) =>
    set((s) => {
      const rest = s.items.filter((n) => n.id !== item.id);
      const items = [item, ...rest].sort((a, b) => b.published_at - a.published_at);
      return { items };
    }),

  remove: (id) =>
    set((s) => {
      const victim = s.items.find((n) => n.id === id);
      return {
        items: s.items.filter((n) => n.id !== id),
        unread: victim && victim.read_at === null ? Math.max(0, s.unread - 1) : s.unread,
      };
    }),

  setUnread: (n) => set({ unread: Math.max(0, n) }),

  markRead: async (id) => {
    const target = get().items.find((n) => n.id === id);
    // 幂等：本地已读（或条目已被撤回）则跳过，避免误加未读。
    if (!target || target.read_at !== null) return;
    const rollback = { read_at: target.read_at, unread: get().unread };
    set((s) => ({
      items: s.items.map((n) =>
        n.id === id ? { ...n, read_at: Math.floor(Date.now() / 1000) } : n,
      ),
      unread: Math.max(0, s.unread - 1),
    }));
    try {
      await notificationsApi.markRead(id);
    } catch (err) {
      console.error("[notifications] 标记已读失败:", err);
      set((s) => ({
        items: s.items.map((n) => (n.id === id ? { ...n, read_at: rollback.read_at } : n)),
        unread: rollback.unread,
      }));
    }
  },

  markAllRead: async () => {
    if (get().unread === 0) return;
    const prevItems = get().items;
    const prevUnread = get().unread;
    const now = Math.floor(Date.now() / 1000);
    set((s) => ({
      items: s.items.map((n) => (n.read_at === null ? { ...n, read_at: now } : n)),
      unread: 0,
    }));
    try {
      await notificationsApi.readAll();
    } catch (err) {
      console.error("[notifications] 全部已读失败:", err);
      // 回滚到快照，再重拉一次以服务端权威状态纠偏。
      set({ items: prevItems, unread: prevUnread });
      void get().pull();
    }
  },

  pull: async () => {
    // 个人账号不提供企业通知：一次 400 后永久跳过，避免每次重连重复失败（UX 报告 P1-2）。
    if (get().disabled) return;
    try {
      const since = get().syncSince;
      const res = await notificationsApi.list({ since: since ?? undefined, limit: PULL_LIMIT });
      set((s) => ({
        items: [...res.notifications, ...s.items]
          // 按 id 去重（WS 推送可能先行到达），保持 published_at 降序。
          .filter((n, i, arr) => arr.findIndex((x) => x.id === n.id) === i)
          .sort((a, b) => b.published_at - a.published_at),
        unread: res.unread,
        syncSince: res.next_since ?? s.syncSince,
      }));
    } catch (err) {
      // 后端对非企业账号返回 400（仅企业账号提供通知）：静默降级为禁用，
      // 不再反复轮询，也不向用户抛错误（通知中心展示为空态文案）。
      if ((err as Error & { status?: number }).status === 400) {
        set({ disabled: true });
        return;
      }
      console.error("[notifications] 增量拉取失败:", err);
    }
  },
}));
