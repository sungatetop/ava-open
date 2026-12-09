/**
 * 在线帮助文档入口（飞书知识库首页）。
 * 供用户菜单（Sidebar）与个人中心（UserSettings）共用，单一事实源。
 */

/** 帮助文档 URL。 */
export const HELP_DOC_URL = "https://my.feishu.cn/wiki/Q3i1w5LCaiwvCSks5qBcQuDVnbh";

/** 在外部浏览器打开链接：Tauri 运行时用 plugin-opener，浏览器模式回退 window.open。 */
export function openExternal(url: string): void {
  void import("@tauri-apps/plugin-opener")
    .then((m) => m.openUrl(url))
    .catch(() => {
      window.open(url, "_blank", "noopener,noreferrer");
    });
}
