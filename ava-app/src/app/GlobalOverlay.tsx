/**
 * 全局浮窗层（管家对话的「浮窗 / 胶囊 / 嵌入」三态宿主）。
 *
 * 挂在 `AppShell` 的 `<main>` 内、路由之上：
 * - 容器本身 `absolute inset-0 pointer-events-none`，不参与任何视图布局；
 * - 浮窗用 fixed 定位覆盖整个窗口，嵌入态则铺满主内容区（absolute inset-0）；
 * - 三态挂的是同一个 `ButlerConversation`（同一份对话日志与草稿），切换不丢内容。
 *
 * 拖拽/缩放用 pointer events（与 Tauri 悬浮窗交互习惯一致），位置尺寸写
 * `overlayStore` 并持久化；窗口尺寸变化时把矩形钳制回可视区内。
 */

import { useCallback, useEffect, useRef } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { Minus, PanelTop, X } from "lucide-react";

import { useButlerStore } from "../store/butlerStore";
import { useChatStore } from "../store/chatStore";
import {
  OVERLAY_MIN_H,
  OVERLAY_MIN_W,
  useOverlayStore,
  type OverlayRect,
} from "../store/overlayStore";
import { ButlerConversation } from "../components/butler/ButlerConversation";
import { ButlerAvatar } from "../components/butler/ButlerAvatar";
import { Tooltip } from "../components/common/Tooltip";

/** 浮窗不被拖出可视区的边距（顶部留标题栏高度）。 */
const EDGE = 8;
const TOP_SAFE = 44;

/** 把矩形钳制进视口（宽高不超出，位置不越界）。 */
function clampRect(rect: OverlayRect): OverlayRect {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const w = Math.min(Math.max(rect.w, OVERLAY_MIN_W), Math.max(OVERLAY_MIN_W, vw - EDGE * 2));
  const h = Math.min(Math.max(rect.h, OVERLAY_MIN_H), Math.max(OVERLAY_MIN_H, vh - TOP_SAFE - EDGE));
  return {
    w,
    h,
    x: Math.min(Math.max(rect.x, EDGE), Math.max(EDGE, vw - w - EDGE)),
    y: Math.min(Math.max(rect.y, TOP_SAFE), Math.max(TOP_SAFE, vh - h - EDGE)),
  };
}

/** 运行态胶囊（思考中 / 待命）。 */
function StatusChip({ running }: { running: boolean }) {
  return (
    <span
      className={`flex items-center gap-1.5 rounded-full px-2 py-0.5 text-10 ${
        running
          ? "bg-[var(--color-accent)] text-white"
          : "bg-[var(--color-bg-tertiary)] text-[var(--color-text-secondary)]"
      }`}
    >
      <span
        className={`size-1.5 rounded-full ${
          running ? "animate-pulse bg-white/90" : "bg-[var(--color-text-tertiary)]"
        }`}
      />
      {running ? "思考中" : "待命"}
    </span>
  );
}

export function GlobalOverlay() {
  const mode = useOverlayStore((s) => s.mode);
  const rect = useOverlayStore((s) => s.rect);
  const setRect = useOverlayStore((s) => s.setRect);
  const floatOut = useOverlayStore((s) => s.floatOut);
  const toPage = useOverlayStore((s) => s.toPage);
  const toPill = useOverlayStore((s) => s.toPill);

  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const unread = useButlerStore((s) => s.unread);
  // 浮层角标 = 信箱未读 + 对话未读（与悬浮球角标同一口径）。
  const conversationUnread = useButlerStore((s) => s.conversationUnread);
  const runningSessions = useChatStore((s) => s.runningSessions);
  const running = Boolean(butlerSessionId && runningSessions.includes(butlerSessionId));

  const dragRef = useRef<{ x: number; y: number; origin: OverlayRect } | null>(null);

  // 窗口尺寸变化：把浮窗钳制回可视区（嵌入态不需要）。
  useEffect(() => {
    if (mode !== "float") return;
    const onResize = () => {
      const clamped = clampRect(useOverlayStore.getState().rect);
      setRect(clamped);
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [mode, setRect]);

  /** 标题栏拖拽：按下记录起点，移动时按增量更新位置。 */
  const onHeaderPointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      // 图标可能渲染为 SVGElement（非 HTMLElement），用 Element.closest 判断，
      // 否则点按钮也会被当成拖拽起点（setPointerCapture 会吞掉按钮 click）。
      const target = e.target as Element | null;
      if (target?.closest?.("button")) return;
      dragRef.current = { x: e.clientX, y: e.clientY, origin: { ...rect } };
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    },
    [rect],
  );

  const onHeaderPointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const d = dragRef.current;
      if (!d) return;
      const next = clampRect({
        ...d.origin,
        x: d.origin.x + (e.clientX - d.x),
        y: d.origin.y + (e.clientY - d.y),
      });
      setRect(next);
    },
    [setRect],
  );

  const onHeaderPointerUp = useCallback(() => {
    dragRef.current = null;
  }, []);

  /** 八向缩放：按方向改 left/top/width/height。 */
  const startResize = useCallback(
    (dir: string) => (e: React.PointerEvent<HTMLSpanElement>) => {
      e.preventDefault();
      e.stopPropagation();
      const start = { x: e.clientX, y: e.clientY, rect: { ...rect } };
      const el = e.currentTarget;
      el.setPointerCapture(e.pointerId);
      const onMove = (ev: PointerEvent) => {
        const dx = ev.clientX - start.x;
        const dy = ev.clientY - start.y;
        const next = { ...start.rect };
        if (dir.includes("e")) next.w = start.rect.w + dx;
        if (dir.includes("s")) next.h = start.rect.h + dy;
        if (dir.includes("w")) {
          next.w = start.rect.w - dx;
          next.x = start.rect.x + dx;
        }
        if (dir.includes("n")) {
          next.h = start.rect.h - dy;
          next.y = start.rect.y + dy;
        }
        const clamped = clampRect(next);
        setRect(clamped);
      };
      const onUp = () => {
        el.removeEventListener("pointermove", onMove);
        el.removeEventListener("pointerup", onUp);
      };
      el.addEventListener("pointermove", onMove);
      el.addEventListener("pointerup", onUp);
    },
    [rect, setRect],
  );

  // 浮窗 ⇄ 胶囊 ⇄ 页面 是同一套视图的三种呈现：这里只负责「搬到浮窗」的容器，
  // 进出都用 spring（弹性展开 / 弹性收回），而不是瞬时挂载卸载。
  const spring = { type: "spring", stiffness: 300, damping: 30, mass: 0.9 } as const;

  return (
    <AnimatePresence>
      {mode === "pill" ? (
        <Tooltip key="butler-pill" content="展开管家" side="top">
          <motion.button
            type="button"
            onClick={floatOut}
            style={{ left: rect.x, top: rect.y }}
            initial={{ opacity: 0, scale: 0.8 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0, scale: 0.8 }}
            transition={spring}
            aria-label="展开管家"
            className="pointer-events-auto fixed z-[60] flex items-center gap-2 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] py-1.5 pl-2.5 pr-3 shadow-lg transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <ButlerAvatar className="size-5" />
            <span className="text-12 font-medium text-[var(--color-text-primary)]">管家</span>
            {running ? (
              <span className="size-1.5 animate-pulse rounded-full bg-[var(--color-accent)]" />
            ) : null}
            {unread + conversationUnread > 0 ? (
              <span className="flex h-4 min-w-4 items-center justify-center rounded-full bg-[var(--color-danger)] px-1 text-10 font-semibold text-white">
                {unread + conversationUnread > 9 ? "9+" : unread + conversationUnread}
              </span>
            ) : null}
          </motion.button>
        </Tooltip>
      ) : mode === "float" ? (
        <motion.div
          key="butler-float"
          initial={{ opacity: 0, scale: 0.94, y: 14 }}
          animate={{ opacity: 1, scale: 1, y: 0 }}
          exit={{ opacity: 0, scale: 0.95, y: 12 }}
          transition={spring}
          style={{ left: rect.x, top: rect.y, width: rect.w, height: rect.h, transformOrigin: "center" }}
          className="pointer-events-auto fixed z-[60] flex flex-col overflow-hidden rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-2xl"
        >
          {/* 标题栏：拖拽区 + 三态动作 */}
          <div
            className="flex h-9 shrink-0 cursor-grab select-none items-center gap-2 border-b border-[var(--color-border-subtle)] px-2.5 active:cursor-grabbing"
            onPointerDown={onHeaderPointerDown}
            onPointerMove={onHeaderPointerMove}
            onPointerUp={onHeaderPointerUp}
          >
            <ButlerAvatar className="size-5" />
            <span className="text-12 font-semibold text-[var(--color-text-primary)]">管家</span>
            <StatusChip running={running} />
            <div className="ml-auto flex items-center">
              <Tooltip content="收回页面" side="bottom">
                <button
                  type="button"
                  className="flex size-6 items-center justify-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  aria-label="收回页面"
                  onClick={toPage}
                >
                  <PanelTop size={13} />
                </button>
              </Tooltip>
              <Tooltip content="最小化为胶囊" side="bottom">
                <button
                  type="button"
                  className="flex size-6 items-center justify-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  aria-label="最小化为胶囊"
                  onClick={toPill}
                >
                  <Minus size={13} />
                </button>
              </Tooltip>
              <Tooltip content="关闭浮窗（不销毁会话）" side="bottom">
                <button
                  type="button"
                  className="flex size-6 items-center justify-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  aria-label="关闭浮窗（不销毁会话）"
                  onClick={toPill}
                >
                  <X size={13} />
                </button>
              </Tooltip>
            </div>
          </div>

          <ButlerConversation variant="overlay" />

          {/* 八向缩放热区 */}
          {[
            ["n", "left-2 right-2 top-0 h-1.5 cursor-ns-resize"],
            ["s", "left-2 right-2 bottom-0 h-1.5 cursor-ns-resize"],
            ["w", "top-2 bottom-2 left-0 w-1.5 cursor-ew-resize"],
            ["e", "top-2 bottom-2 right-0 w-1.5 cursor-ew-resize"],
            ["nw", "left-0 top-0 size-2.5 cursor-nwse-resize"],
            ["ne", "right-0 top-0 size-2.5 cursor-nesw-resize"],
            ["sw", "left-0 bottom-0 size-2.5 cursor-nesw-resize"],
            ["se", "right-0 bottom-0 size-2.5 cursor-nwse-resize"],
          ].map(([dir, cls]) => (
            <span
              key={dir}
              aria-hidden
              className={`absolute z-10 ${cls}`}
              onPointerDown={startResize(dir)}
            />
          ))}
        </motion.div>
      ) : null}
    </AnimatePresence>
  );
}
