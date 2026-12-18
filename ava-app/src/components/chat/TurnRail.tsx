/**
 * 轮次导引 rail（对标 dsh TurnNavigator 简化版）：右缘固定间距刻度轨，
 * hover 出该轮用户提问预览，点击跳转到对应轮次。不做未加载轮次枚举与
 * 虚拟化（dsh 完整版的 loadThrough / @tanstack/react-virtual 为已知差异），
 * 轨道超高时内部滚动。
 */
import { memo, useState } from "react";
import { motion } from "framer-motion";

export interface TurnRailItem {
  /** 轮次稳定标识（groupTurns 的 turn.id，即容器 data-turn-index 对应项）。 */
  id: string;
  /** 该轮用户提问预览文案；无 user 前缀轮为 null（预览退化为轮次序号）。 */
  preview: string | null;
}

interface TurnRailProps {
  items: TurnRailItem[];
  /** 视口顶部所在轮次（MessageList 滚动几何计算）；null = 顶部在任何轮次之前。 */
  activeIndex: number | null;
  onNavigate: (index: number) => void;
}

/** 相邻刻度间距（px，对标 dsh TURN_SPACING_PX）。 */
const TURN_SPACING = 10;
/** 轨道上下内边距（px，对标 dsh RAIL_INSET_PX）。 */
const RAIL_INSET = 6;
/** 预览面板标称高度（px），用于垂直位置钳制（对标 dsh --turn-preview-height）。 */
const PREVIEW_HEIGHT = 100;

export const TurnRail = memo(function TurnRail({ items, activeIndex, onNavigate }: TurnRailProps) {
  const [previewIndex, setPreviewIndex] = useState<number | null>(null);
  const preview = previewIndex === null ? null : items[previewIndex];
  const previewTop = previewIndex === null ? 0 : previewIndex * TURN_SPACING + RAIL_INSET;
  return (
    <nav
      aria-label="轮次导引"
      className="absolute right-3 top-1/2 z-[var(--z-dropdown)] hidden w-7 -translate-y-1/2 min-[900px]:block"
      onPointerLeave={() => setPreviewIndex(null)}
    >
      {/* 刻度列：固定 10px 间距，超高内部滚动（无虚拟化，对标 dsh 的简化差异） */}
      <div
        className="scrollbar-hide max-h-[420px] overflow-y-auto"
        style={{ padding: `${RAIL_INSET}px 0` }}
      >
        {items.map((item, i) => {
          const active = i === activeIndex;
          const hovered = i === previewIndex;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onNavigate(i)}
              onPointerEnter={() => setPreviewIndex(i)}
              aria-label={`跳到第 ${i + 1} 轮`}
              aria-current={active ? "true" : undefined}
              className="flex h-[10px] w-full cursor-pointer items-center justify-end"
            >
              {/* 刻度：右对齐短横线，静止 0.6 → hover 0.9 → active 满长（对标 dsh .mark） */}
              <span
                className={[
                  "block h-[2px] w-5 origin-right rounded-full transition-[scale,background-color] duration-[var(--duration-fast)] ease-[var(--ease-out)]",
                  active
                    ? "scale-x-100 bg-[var(--color-text-primary)]"
                    : hovered
                      ? "scale-x-[0.9] bg-[var(--color-text-secondary)]"
                      : "scale-x-[0.6] bg-[var(--color-border-default)]",
                ].join(" ")}
              />
            </button>
          );
        })}
      </div>
      {/* hover 预览：轨左侧浮层，垂直跟随刻度并钳制在轨道范围内（对标 dsh .preview） */}
      {preview !== null && previewIndex !== null && (
        <motion.div
          initial={{ opacity: 0, x: 4 }}
          animate={{ opacity: 1, x: 0 }}
          transition={{ duration: 0.12, ease: "easeOut" }}
          className="pointer-events-none absolute right-full mr-2.5 w-72 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3 shadow-[var(--shadow-md)]"
          style={{
            top: `clamp(0px, ${previewTop - PREVIEW_HEIGHT / 2}px, calc(100% - ${PREVIEW_HEIGHT}px))`,
          }}
        >
          <div className="line-clamp-1 text-12 text-[var(--color-text-secondary)]">
            {preview.preview ?? `第 ${previewIndex + 1} 轮`}
          </div>
        </motion.div>
      )}
    </nav>
  );
});
