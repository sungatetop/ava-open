import React, { cloneElement, useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

/** tooltip 文本形态：capsule 单行（图标说明/快捷键），multiline 多行（路径/错误，最多 3 行）。 */
export type TooltipVariant = "capsule" | "multiline";
/** 期望方位；空间不足时按 top → bottom → right → left 顺序翻转。 */
export type TooltipSide = "top" | "bottom" | "left" | "right";

/** hover 打开延迟（略低于系统 500ms，密集图标不误触）。 */
const OPEN_DELAY = 400;
/** 关闭宽限：允许 trigger → tooltip 间短暂穿越不闪断。 */
const CLOSE_DELAY = 80;
/** 退场过渡时长，与 80ms 出场规格对齐。 */
const EXIT_MS = 80;
/** 免延迟窗口：任一 tooltip 刚关闭后，300ms 内打开其它 tooltip 立即显示。 */
const WARM_WINDOW = 300;
/** 视口边缘留白（clamp 用）。 */
const VIEWPORT_PAD = 8;
/** 箭头距浮层边缘最小内缩。 */
const ARROW_INSET = 12;

let warmUntil = 0;

interface TooltipProps {
  /** 提示内容；截断文本场景由本组件承担全文，trigger 不再保留原生 title（否则双提示）。 */
  content: React.ReactNode;
  /** 触发器元素（须能接收 aria-describedby，通常为 button / span）。 */
  children: React.ReactElement;
  variant?: TooltipVariant;
  side?: TooltipSide;
  /** 为 true 时不显示（如触发器自身已是禁用态的无意义提示）。 */
  disabled?: boolean;
  /** 包裹触发器的容器类名：默认 inline-flex；整行触发器传 block w-full。 */
  wrapperClassName?: string;
}

interface TipPosition {
  top: number;
  left: number;
  side: TooltipSide;
  /** 箭头沿交叉轴的偏移（相对浮层起点）。 */
  arrow: number;
}

const OPPOSITE: Record<TooltipSide, TooltipSide> = {
  top: "bottom",
  bottom: "top",
  left: "right",
  right: "left",
};

/**
 * 统一 Tooltip：portal 到 body（避免被侧栏/画布/Modal 的 overflow 裁切），
 * 固定定位 + 打开时测量一次，四个方位翻转与交叉轴 clamp，明暗主题各一档底色。
 */
export function Tooltip({
  content,
  children,
  variant = "capsule",
  side = "top",
  disabled = false,
  wrapperClassName = "inline-flex",
}: TooltipProps) {
  const id = useId();
  const anchorRef = useRef<HTMLSpanElement>(null);
  const tipRef = useRef<HTMLDivElement>(null);
  const openTimer = useRef<number>(0);
  const closeTimer = useRef<number>(0);
  const [mounted, setMounted] = useState(false);
  const [shown, setShown] = useState(false);
  const [pos, setPos] = useState<TipPosition | null>(null);
  // 每次打开都重新测量：关闭宽限期内再次打开时 mounted 未变化，需要显式触发一次定位。
  const [measureKey, setMeasureKey] = useState(0);

  const clearTimers = () => {
    window.clearTimeout(openTimer.current);
    window.clearTimeout(closeTimer.current);
  };

  const open = useCallback(
    (immediate: boolean) => {
      if (disabled || !content) return;
      // 触屏（hover: none）不显示：长按会与文本选择冲突，信息须另有常显通道。
      if (window.matchMedia("(hover: none)").matches) return;
      clearTimers();
      const delay = immediate || Date.now() < warmUntil ? 0 : OPEN_DELAY;
      openTimer.current = window.setTimeout(() => {
        setMounted(true);
        setMeasureKey((key) => key + 1);
        warmUntil = 0;
      }, delay);
    },
    [content, disabled],
  );

  const close = useCallback(() => {
    clearTimers();
    closeTimer.current = window.setTimeout(() => {
      setShown(false);
      closeTimer.current = window.setTimeout(() => {
        setMounted(false);
        warmUntil = Date.now() + WARM_WINDOW;
      }, EXIT_MS);
    }, CLOSE_DELAY);
  }, []);

  // 挂载后测量并定位；内容变化（如异步文案）时再测一次。
  useLayoutEffect(() => {
    if (!mounted) return;
    const anchor = anchorRef.current?.getBoundingClientRect();
    const tip = tipRef.current?.getBoundingClientRect();
    if (!anchor || !tip) return;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const gap = 6; // --tooltip-offset
    const candidates: TooltipSide[] = [side, OPPOSITE[side], "right", "left"];
    const fits = (s: TooltipSide) =>
      s === "top"
        ? anchor.top - tip.height - gap >= VIEWPORT_PAD
        : s === "bottom"
          ? anchor.bottom + tip.height + gap <= vh - VIEWPORT_PAD
          : s === "left"
            ? anchor.left - tip.width - gap >= VIEWPORT_PAD
            : anchor.right + tip.width + gap <= vw - VIEWPORT_PAD;
    const finalSide = candidates.find(fits) ?? side;
    const cx = anchor.left + anchor.width / 2;
    const cy = anchor.top + anchor.height / 2;
    let top: number;
    let left: number;
    let arrow: number;
    if (finalSide === "top" || finalSide === "bottom") {
      top = finalSide === "top" ? anchor.top - tip.height - gap : anchor.bottom + gap;
      left = Math.min(Math.max(cx - tip.width / 2, VIEWPORT_PAD), Math.max(vw - tip.width - VIEWPORT_PAD, VIEWPORT_PAD));
      arrow = Math.min(Math.max(cx - left, ARROW_INSET), Math.max(tip.width - ARROW_INSET, ARROW_INSET));
    } else {
      left = finalSide === "left" ? anchor.left - tip.width - gap : anchor.right + gap;
      top = Math.min(Math.max(cy - tip.height / 2, VIEWPORT_PAD), Math.max(vh - tip.height - VIEWPORT_PAD, VIEWPORT_PAD));
      arrow = Math.min(Math.max(cy - top, ARROW_INSET), Math.max(tip.height - ARROW_INSET, ARROW_INSET));
    }
    setPos({ top, left, side: finalSide, arrow });
    setShown(true);
  }, [mounted, measureKey, content, side]);

  // 滚动 / 点击 / Esc 立即关闭：滚动中 tooltip 会脱离锚点；点击（如 hover 图标
  // 后打开通知面板）时 tooltip 若不关会叠压在新弹层标题之上（UX 报告 V8）。
  useEffect(() => {
    if (!mounted) return;
    const dismiss = () => {
      clearTimers();
      setShown(false);
      setMounted(false);
      warmUntil = 0;
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        dismiss();
      }
    };
    window.addEventListener("scroll", dismiss, true);
    window.addEventListener("wheel", dismiss, { passive: true });
    window.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("scroll", dismiss, true);
      window.removeEventListener("wheel", dismiss);
      window.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [mounted]);

  useEffect(() => clearTimers, []);

  const transformOrigin =
    pos?.side === "top"
      ? "bottom center"
      : pos?.side === "bottom"
        ? "top center"
        : pos?.side === "left"
          ? "right center"
          : "left center";

  // 进场位移方向与最终方位相反，让浮层「从 trigger 长出」。
  const enterShift =
    (pos?.side ?? side) === "top"
      ? "translateY(2px)"
      : (pos?.side ?? side) === "bottom"
        ? "translateY(-2px)"
        : (pos?.side ?? side) === "left"
          ? "translateX(2px)"
          : "translateX(-2px)";

  const arrowStyle: React.CSSProperties =
    pos && (pos.side === "top" || pos.side === "bottom")
      ? { left: pos.arrow - 3, [pos.side === "top" ? "bottom" : "top"]: -3 }
      : pos
        ? { top: pos.arrow - 3, [pos.side === "left" ? "right" : "left"]: -3 }
        : {};

  return (
    <>
      <span
        ref={anchorRef}
        // 内部原生 disabled 按钮会吞掉指针事件（不派发也不冒泡），导致悬停永远
        // 到不了 wrapper——tooltip 不可达；对禁用按钮置 pointer-events:none 让
        // 事件穿透到本层（禁用态本就无交互语义），tooltip 才能对禁用态生效。
        className={`${wrapperClassName} [&_button:disabled]:pointer-events-none`}
        onPointerEnter={() => open(false)}
        onPointerLeave={close}
        onFocusCapture={(event) => {
          // 仅键盘聚焦即显示（鼠标点击聚焦不弹），键盘用户不必等待。
          if ((event.target as HTMLElement).matches?.(":focus-visible")) open(true);
        }}
        onBlurCapture={close}
      >
        {cloneElement(children as React.ReactElement<Record<string, unknown>>, {
          "aria-describedby": mounted ? id : undefined,
        })}
      </span>
      {mounted &&
        createPortal(
          <div
            ref={tipRef}
            id={id}
            role="tooltip"
            data-state={shown ? "open" : "closed"}
            style={{
              top: pos?.top ?? -9999,
              left: pos?.left ?? -9999,
              zIndex: "var(--z-tooltip)" as unknown as number,
              transformOrigin,
              // 进场 120ms（opacity + scale .96→1 + 2px 方向位移），出场 80ms 只淡出；
              // 定位类浮层不用 overshoot，避免「抖动定位」错觉。
              opacity: shown ? 1 : 0,
              transform: shown ? "none" : `scale(.96) ${enterShift}`,
              transitionDuration: shown ? "120ms" : "80ms",
            }}
            className={`pointer-events-none fixed rounded-[var(--tooltip-radius)] bg-[var(--color-bg-tooltip)] px-[var(--tooltip-pad-x)] py-[var(--tooltip-pad-y)] text-[var(--color-text-tooltip)] shadow-[0_2px_8px_rgba(0,0,0,.16),0_8px_24px_rgba(0,0,0,.12)] transition-[opacity,transform] ease-[var(--ease-out)] ${
              variant === "capsule"
                ? "max-w-[var(--tooltip-max-w)] whitespace-nowrap"
                : "line-clamp-3 max-w-[var(--tooltip-max-w)] [overflow-wrap:anywhere]"
            }`}
          >
            <span
              className="block"
              style={{
                fontSize: "var(--tooltip-font-size)",
                lineHeight: "var(--tooltip-line-height)",
                fontWeight: "var(--weight-regular)",
              }}
            >
              {content}
            </span>
            {pos && (
              <span
                aria-hidden="true"
                className="absolute h-[var(--tooltip-arrow)] w-[var(--tooltip-arrow)] rotate-45 bg-[var(--color-bg-tooltip)]"
                style={arrowStyle}
              />
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
