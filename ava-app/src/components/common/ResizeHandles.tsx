/**
 * 无边框悬浮窗的 8 向缩放热区（管家面板 / CUA 预览窗共用；Tauri 环境守卫由
 * 父级负责）。
 *
 * pointerdown 只调一次 startResizeDragging(direction) 进入系统原生 resize
 * 循环——零逐帧 IPC、手感原生，尺寸上下界由窗口 min/max 约束兜底。热区
 * 覆盖窗口外沿（边 4px / 角 12px），z-index 高于卡片：顶栏上沿 4px 归缩放，
 * 其余仍是拖动区，避免「想拉上边却拖走窗口」。容器 pointer-events:none，
 * 仅热区自身可命中，不影响面板内滚动与输入。
 */

import type { PointerEvent as ReactPointerEvent } from "react";

import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

/** 缩放方向（对齐 Tauri `ResizeDirection` 的字符串字面量）。 */
type Dir = "East" | "North" | "NorthEast" | "NorthWest" | "South" | "SouthEast" | "SouthWest" | "West";

/** 8 向热区：方向 → 定位样式（Tailwind 工具类，逻辑像素）。 */
const HANDLES: ReadonlyArray<{ dir: Dir; className: string }> = [
  { dir: "North", className: "inset-x-0 top-0 h-1 cursor-ns-resize" },
  { dir: "South", className: "inset-x-0 bottom-0 h-1 cursor-ns-resize" },
  { dir: "West", className: "inset-y-0 left-0 w-1 cursor-ew-resize" },
  { dir: "East", className: "inset-y-0 right-0 w-1 cursor-ew-resize" },
  { dir: "NorthWest", className: "left-0 top-0 size-3 cursor-nwse-resize" },
  { dir: "NorthEast", className: "right-0 top-0 size-3 cursor-nesw-resize" },
  { dir: "SouthWest", className: "bottom-0 left-0 size-3 cursor-nesw-resize" },
  { dir: "SouthEast", className: "bottom-0 right-0 size-3 cursor-nwse-resize" },
];

export function ResizeHandles() {
  const onPointerDown = (dir: Dir) => (e: ReactPointerEvent<HTMLDivElement>) => {
    // 阻止文本选区与父级 drag-region 抢占，随后进入系统原生 resize 循环。
    e.preventDefault();
    e.stopPropagation();
    getCurrentWebviewWindow()
      .startResizeDragging(dir)
      .catch((err) => console.debug("[resize] 缩放拖拽失败:", err));
  };
  return (
    <div aria-hidden className="pointer-events-none absolute inset-0 z-50">
      {HANDLES.map((h) => (
        <div
          key={h.dir}
          className={`pointer-events-auto absolute ${h.className}`}
          onPointerDown={onPointerDown(h.dir)}
        />
      ))}
    </div>
  );
}
