// 通知事件处理（从 chatStore.ts 拆分，纯搬移不改逻辑）：square 经 ava-server
// 代理透传的 notification.created / notification.revoked 全局事件分派——
// 通知 upsert + 未读计数 + toast + OS 通知 / 本地移除。由 chatStore 的
// initGlobalEvents 调用。

import type { NotificationItem, NotificationLevel } from "../types/notification";
import type { NotificationPayload } from "../types/wsFrames";
import { useNotificationStore } from "./notificationStore";
import { useToastStore } from "./toastStore";
import { maybeSendOsNotice } from "../components/notification/osNotice";

/** 从通知事件载荷取通知 id：square WS 帧用 notification_id，透传对象本体为 id。 */
function notificationIdOf(payload: Record<string, unknown>): string | null {
  if (typeof payload.id === "string" && payload.id) return payload.id;
  if (typeof payload.notification_id === "string" && payload.notification_id) {
    return payload.notification_id;
  }
  return null;
}

function isNotificationLevel(value: unknown): value is NotificationLevel {
  return value === "info" || value === "success" || value === "warning" || value === "critical";
}

/** notification.created 分派：payload 为通知对象本体 → upsert + 未读 +1 + toast + OS 通知。 */
export function handleNotificationCreated(payload: NotificationPayload) {
  const record = payload as Record<string, unknown>;
  const id = notificationIdOf(record);
  if (!id || typeof record.title !== "string") return;
  const item: NotificationItem = {
    id,
    title: record.title,
    body: typeof record.body === "string" ? record.body : "",
    level: isNotificationLevel(record.level) ? record.level : "info",
    category: typeof record.category === "string" ? record.category : "system",
    link: typeof record.link === "string" && record.link ? record.link : null,
    payload: typeof record.payload === "string" ? record.payload : null,
    published_at:
      typeof record.published_at === "number"
        ? record.published_at
        : Math.floor(Date.now() / 1000),
    expire_at: typeof record.expire_at === "number" ? record.expire_at : null,
    read_at: typeof record.read_at === "number" ? record.read_at : null,
  };
  const store = useNotificationStore.getState();
  // 幂等：WS 推送与 HTTP 补拉可能双路到达，已存在仅刷新内容，不重复计未读。
  const exists = store.items.some((n) => n.id === id);
  store.upsert(item);
  if (!exists) store.setUnread(store.unread + 1);
  // critical 用更高强调文案（error 级 toast），其余按级别透传。
  if (item.level === "critical") {
    useToastStore.getState().addToast("error", "紧急通知", `${item.title} — ${item.body}`);
  } else {
    useToastStore.getState().addToast(item.level, item.title, item.body);
  }
  maybeSendOsNotice(item);
}

/** notification.revoked 分派：payload 携带通知 id → 从本地列表移除。 */
export function handleNotificationRevoked(payload: NotificationPayload) {
  const id = notificationIdOf(payload as Record<string, unknown>);
  if (id) useNotificationStore.getState().remove(id);
}
