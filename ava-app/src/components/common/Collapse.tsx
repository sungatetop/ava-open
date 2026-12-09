import { type ReactNode } from "react";

/**
 * 折叠容器（UI 规范 R7）：Grid 0fr→1fr 高度过渡，内容保持挂载、overflow 裁切，
 * 展开/收起平滑无跳变（替代条件渲染瞬时切换与 max-h 突变）。
 */
export function Collapse({
  open,
  className,
  children,
}: {
  open: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div
      className={`grid transition-[grid-template-rows] duration-[var(--duration-normal)] ease-[var(--ease-out)] ${className ?? ""}`}
      style={{ gridTemplateRows: open ? "1fr" : "0fr" }}
      aria-hidden={!open}
      inert={!open}
    >
      <div className="min-h-0 overflow-hidden">{children}</div>
    </div>
  );
}
