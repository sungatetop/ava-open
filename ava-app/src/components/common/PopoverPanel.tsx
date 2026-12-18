import type { CSSProperties, ReactNode } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { EASE_OUT, EASE_SPRING_SOFT } from "../../constants/motion";

export type PopDirection = "up" | "down";

/**
 * 浮层进出场动效统一封装（弹出菜单/下拉/候选面板共用）。
 *
 * 规范（见 docs/report/ui-popover-motion-review.md 第 5 节）：
 * - 进场 `opacity 0→1 + scale 0.97→1 + 沿弹出方向 4px→0`，0.16s；
 *   出场反向 0.12s，快进慢出的反面——高频路径出场必须更快；
 * - `transform-origin` 随弹出边，面板"从触发按钮方向长出来"；
 * - 只动 transform/opacity；reduced-motion 由全局 motion tokens 归零时长降级。
 *
 * 仅做视觉包裹：定位类经 className 透传，条件逻辑/点击外部关闭由调用方持有。
 */
export function PopoverPanel({
  open,
  dir = "up",
  className,
  style,
  children,
}: {
  open: boolean;
  dir?: PopDirection;
  className?: string;
  /** 定位类内联样式（如右键菜单的 left/top）；与 className 一样只做透传。 */
  style?: CSSProperties;
  children: ReactNode;
}) {
  const dy = dir === "up" ? 4 : -4;
  return (
    <AnimatePresence>
      {open && (
        <motion.div
          initial={{ opacity: 0, scale: 0.97, y: dy }}
          animate={{ opacity: 1, scale: 1, y: 0 }}
          exit={{
            opacity: 0,
            scale: 0.97,
            y: dy,
            transition: { duration: 0.12, ease: EASE_OUT },
          }}
          transition={{ duration: 0.16, ease: EASE_SPRING_SOFT }}
          style={{ transformOrigin: dir === "up" ? "bottom center" : "top center", ...style }}
          className={className}
        >
          {children}
        </motion.div>
      )}
    </AnimatePresence>
  );
}
