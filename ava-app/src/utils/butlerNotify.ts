//! 管家通知工具：OS 系统通知与 L4 必达提醒。
//!
//! 从 `ButlerConversation` 抽出，供 store 的全局事件处理器与各视图共用——
//! store 不能反向依赖组件（会形成循环引用），因此去重状态也放在本模块。

/** 系统通知（Tauri 插件；纯浏览器验证环境静默降级）。 */
export async function sendSystemNotice(title: string, body: string) {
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
    console.debug("[butler] 系统通知不可用:", err);
  }
}

/** 路径取文件名（兼容 / 与 \ 分隔）。 */
function fileNameOf(path: string): string {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
}

/** 同一 Webview 内已弹过提醒的条目 id（跨窗口去重依赖各窗口各自的实例）。 */
let lastEscalationNotifyId: string | null = null;

/** L4 升级必达的兜底提醒：面板收起/隐藏时经 OS 通知触达（同条目仅一次）。 */
export function notifyEscalationOnce(entry: { id: string; kind?: string; content: string }) {
  if (lastEscalationNotifyId === entry.id) return;
  lastEscalationNotifyId = entry.id;
  const kind = entry.kind ?? "text";
  const summary =
    kind === "file"
      ? fileNameOf(entry.content)
      : kind === "image"
        ? "[图片]"
        : kind === "video"
          ? "[视频]"
          : entry.content.slice(0, 80);
  void sendSystemNotice("管家需要你处理", summary);
}
