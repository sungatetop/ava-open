import { AlertTriangle } from "lucide-react";

/** 通用加载失败提示。 */
export function LoadFallback({ label }: { label: string }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 p-6 text-center">
      <AlertTriangle size={28} className="text-[var(--color-text-tertiary)]" />
      <p className="text-sm text-[var(--color-text-secondary)]">{label}</p>
      <p className="text-12 text-[var(--color-text-tertiary)]">无法从本地路径加载该文件</p>
    </div>
  );
}

/** 媒体加载状态容器。 */
export function MediaLoading({ label }: { label: string }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 p-6 text-center">
      <p className="text-sm text-[var(--color-text-secondary)]">{label}</p>
    </div>
  );
}
