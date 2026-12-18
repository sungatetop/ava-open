/**
 * 服务断连横幅（UX 走查 B-2 错误可见性）。
 *
 * 全局常驻 WS 通道断开时透出：挂在 AppShell 主区顶部（absolute 覆盖条，不挤压
 * 视图布局），断连期间常驻显示「正在自动重试」——重连由 events.ts 自动退避完成，
 * 成功后横幅自动消失。「立即重试」跳过剩余退避等待，马上对所有存活 WS 连接
 * 发起下一轮连接尝试。
 */

import { CloudOff, RefreshCw } from "lucide-react";

import { reconnectAllStreams } from "../../events";
import { useConnectionStore } from "../../store/connectionStore";

export function ConnectionBanner() {
  const lost = useConnectionStore((s) => s.globalStream === false);
  if (!lost) return null;
  return (
    <div
      role="status"
      className="absolute inset-x-0 top-0 z-30 flex items-center justify-center gap-2 border-b border-[var(--color-warning-muted)] bg-[var(--color-warning-subtle)] px-4 py-1.5 text-12 text-[var(--color-warning)]"
    >
      <CloudOff size={14} />
      <span>服务连接已断开，正在自动重试…</span>
      <button
        type="button"
        onClick={reconnectAllStreams}
        className="ml-1 flex items-center gap-1 rounded px-1.5 py-0.5 font-medium transition-colors hover:bg-[var(--color-warning-muted)]"
      >
        <RefreshCw size={12} />
        立即重试
      </button>
    </div>
  );
}
