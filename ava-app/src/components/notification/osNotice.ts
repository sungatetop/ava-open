// OS 系统通知（tauri-plugin-notification；复刻 ButlerWindow.tsx sendSystemNotice 的
// 权限协商与降级逻辑，新增系统通知无需改 Cargo.toml 与 capabilities）。
// 投递规则：critical 级别总是弹；其他级别仅窗口未聚焦时弹（document.hasFocus()）。
import type { NotificationItem } from "../../types/notification";

/** 判定该通知是否应弹 OS 系统通知。 */
export function shouldSendOsNotice(item: NotificationItem): boolean {
  if (item.level === "critical") return true;
  return typeof document !== "undefined" && !document.hasFocus();
}

/** 发送 OS 系统通知（插件未就绪/非 Tauri 环境静默降级）。 */
export async function sendOsNotice(title: string, body: string): Promise<void> {
  try {
    const plugin = await import("@tauri-apps/plugin-notification");
    let granted = await plugin.isPermissionGranted();
    if (!granted) {
      granted = (await plugin.requestPermission()) === "granted";
    }
    if (granted) {
      plugin.sendNotification({ title, body });
    }
  } catch (err) {
    // 非 Tauri 环境（纯浏览器验证）下 import 失败：降级为无系统通知。
    console.debug("[notifications] 系统通知不可用:", err);
  }
}

/** 按投递规则发送 OS 系统通知（notification.created 分支调用）。 */
export function maybeSendOsNotice(item: NotificationItem): void {
  if (!shouldSendOsNotice(item)) return;
  void sendOsNotice(item.title, item.body);
}
