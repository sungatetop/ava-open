import { useCallback, useEffect, useRef } from "react";

interface ResizerProps {
  /** 拖拽方向 */
  orientation: "horizontal" | "vertical";
  /** 拖拽时回调，返回当前拖拽位移增量（像素） */
  onResize: (delta: number) => void;
  /** 拖拽开始回调 */
  onResizeStart?: () => void;
  /** 拖拽结束回调 */
  onResizeEnd?: () => void;
  /** 双击重置回调 */
  onDoubleClick?: () => void;
  /** 可访问性标签 */
  ariaLabel?: string;
  /** 是否反向（例如右侧栏往左拖增加宽度） */
  reverse?: boolean;
  className?: string;
}

/**
 * 可访问的拖拽分隔条组件。
 * 支持鼠标拖拽、键盘箭头键（左右/上下 8px，Shift+箭头 32px）、双击重置。
 */
export function Resizer({
  orientation,
  onResize,
  onResizeStart,
  onResizeEnd,
  onDoubleClick,
  ariaLabel,
  reverse = false,
  className = "",
}: ResizerProps) {
  const draggingRef = useRef(false);
  const lastPosRef = useRef(0);
  // 回调经 ref 透传：拖拽期间 window 级监听器持有稳定引用，
  // 父组件因 onResize 触发状态更新而重渲染时不会摘除监听器（否则拖一下即失效）。
  const onResizeRef = useRef(onResize);
  onResizeRef.current = onResize;
  const onResizeStartRef = useRef(onResizeStart);
  onResizeStartRef.current = onResizeStart;
  const onResizeEndRef = useRef(onResizeEnd);
  onResizeEndRef.current = onResizeEnd;

  const isHorizontal = orientation === "horizontal";

  const handlePointerMove = useCallback(
    (event: PointerEvent) => {
      if (!draggingRef.current) return;
      const currentPos = isHorizontal ? event.clientX : event.clientY;
      const rawDelta = currentPos - lastPosRef.current;
      const delta = reverse ? -rawDelta : rawDelta;
      lastPosRef.current = currentPos;
      onResizeRef.current(delta);
    },
    [isHorizontal, reverse],
  );

  const handlePointerUp = useCallback(() => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    document.body.style.cursor = "";
    document.body.style.userSelect = "";
    onResizeEndRef.current?.();
    window.removeEventListener("pointermove", handlePointerMove);
    window.removeEventListener("pointerup", handlePointerUp);
  }, [handlePointerMove]);

  const handlePointerDown = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      event.preventDefault();
      draggingRef.current = true;
      lastPosRef.current = isHorizontal ? event.clientX : event.clientY;
      document.body.style.cursor = isHorizontal ? "col-resize" : "row-resize";
      document.body.style.userSelect = "none";
      onResizeStartRef.current?.();
      window.addEventListener("pointermove", handlePointerMove);
      window.addEventListener("pointerup", handlePointerUp);
    },
    [isHorizontal, handlePointerMove, handlePointerUp],
  );

  useEffect(() => {
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
    };
  }, [handlePointerMove, handlePointerUp]);

  const handleKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>) => {
      const step = event.shiftKey ? 32 : 8;
      const key = event.key;
      let delta = 0;
      if (isHorizontal) {
        if (key === "ArrowLeft") delta = reverse ? step : -step;
        if (key === "ArrowRight") delta = reverse ? -step : step;
      } else {
        if (key === "ArrowUp") delta = -step;
        if (key === "ArrowDown") delta = step;
      }
      if (delta !== 0) {
        event.preventDefault();
        onResize(delta);
      }
    },
    [isHorizontal, reverse, onResize],
  );

  return (
    <div
      role="separator"
      aria-orientation={isHorizontal ? "vertical" : "horizontal"}
      aria-label={ariaLabel}
      tabIndex={0}
      onPointerDown={handlePointerDown}
      onKeyDown={handleKeyDown}
      onDoubleClick={onDoubleClick}
      className={`group relative flex items-center justify-center transition-colors ${
        isHorizontal ? "w-1 cursor-col-resize" : "h-1 cursor-row-resize"
      } shrink-0 outline-none ${className}`}
    >
      <div
        className={`absolute ${
          isHorizontal
            ? "inset-y-0 -left-1 -right-1"
            : "inset-x-0 -top-1 -bottom-1"
        } z-10`}
      />
      <div
        className={`${
          isHorizontal ? "h-full w-px" : "w-full h-px"
        } bg-[var(--color-border-default)] transition-all group-hover:bg-[var(--color-accent)]/60 group-focus-visible:bg-[var(--color-accent)] ${
          isHorizontal
            ? "group-hover:w-0.5 group-focus-visible:w-0.5"
            : "group-hover:h-0.5 group-focus-visible:h-0.5"
        }`}
      />
    </div>
  );
}
