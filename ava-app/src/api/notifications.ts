// 消息通知中心 API（ava-server /v1/notifications/* 代理端点，转发 ava_square 用户信箱）。
// 响应体为 square 透传的扁平格式 {status, notifications, total, unread, next_since} 等。
import { api } from "./client";
import type { NotificationItem } from "../types/notification";

/** 通知列表响应（square 透传格式；next_since 为本页最大 published_at，增量拉取游标）。 */
export interface NotificationListResponse {
  status: string;
  notifications: NotificationItem[];
  total: number;
  unread: number;
  next_since: number | null;
}

export const notificationsApi = {
  /** 我的通知列表（query：unread_only / since / page / limit）。 */
  list: (params: { unreadOnly?: boolean; since?: number; page?: number; limit?: number } = {}) => {
    const query = new URLSearchParams();
    if (params.unreadOnly) query.set("unread_only", "true");
    if (params.since !== undefined) query.set("since", String(params.since));
    if (params.page !== undefined) query.set("page", String(params.page));
    if (params.limit !== undefined) query.set("limit", String(params.limit));
    const qs = query.toString();
    return api.get<NotificationListResponse>(`/v1/notifications${qs ? `?${qs}` : ""}`);
  },

  /** 未读数（供启动/点亮徽标）。 */
  unreadCount: () => api.get<{ status: string; unread: number }>("/v1/notifications/unread-count"),

  /** 全部标记已读，返回更新条数。 */
  readAll: () => api.post<{ status: string; updated: number }>("/v1/notifications/read-all"),

  /** 标记单条已读（幂等，已读则不改动）。 */
  markRead: (id: string) =>
    api.post<{ status: string }>(`/v1/notifications/${encodeURIComponent(id)}/read`),
};
