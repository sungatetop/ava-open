// 编排画布左侧节点工具条：主列（流程/执行/逻辑/数据/扩展）+ 创作列（图像/视频/音频/文本）。
// 两列并排，避免单列过长。默认 icon-only，hover tooltip；顶部按钮可展开为带名称面板。
// 纯移动自 FlowCanvas.tsx（paletteExpanded/paletteHover 状态随唯一消费者迁入，
// 节点创建经 onAddNode 回调交还画布）。

import { useState } from "react";
import { ChevronLeft, ChevronRight, Sparkles } from "lucide-react";
import { AnimatePresence, motion } from "framer-motion";
import { Panel } from "reactflow";
import type { NodeType } from "../../types/orchestration";
import {
  NODE_PALETTE_CREATIVE_GROUPS,
  NODE_PALETTE_MAIN_GROUPS,
  NODE_REGISTRY,
  type NodePaletteGroup,
} from "./nodes/registry";
import { EASE_OUT } from "../../constants/motion";
import { Tooltip } from "../common/Tooltip";

interface NodePaletteProps {
  /** 在画布创建节点（面板点击触发；拖拽落点由画布 onDrop 处理）。 */
  onAddNode: (type: NodeType, position?: { x: number; y: number }, parentId?: string) => void;
  /** 运行中锁定面板（禁用点击与拖拽）。 */
  isRunning?: boolean;
  /** Start 唯一：画布已有 Start 时禁用再添加。 */
  hasStartNode: boolean;
}

export function NodePalette({ onAddNode, isRunning = false, hasStartNode }: NodePaletteProps) {
  // 左侧节点工具条展开态：收起 = icon-only（hover tooltip），展开 = 显示节点名称。
  const [expanded, setExpanded] = useState(false);
  // 工具条 tooltip 受控显隐：纯 CSS hover 在点击后（focus 残留 / WebView hover 卡死）会滞留，
  // 改为 mouseenter/leave + 点击后清除并失焦。
  const [hover, setHover] = useState<string | null>(null);

  // 工具条分组渲染（主列/创作列共用）：icon-only + hover tooltip，或展开显示名称。
  const renderGroups = (groups: NodePaletteGroup[]) =>
    groups.map((group) => (
      <div key={group.title}>
        <div
          className={`pb-1 pt-0.5 text-10 font-medium tracking-wide text-[var(--color-text-tertiary)] ${expanded ? "px-1 text-left" : "text-center"}`}
        >
          {group.title}
        </div>
        <div className={`flex flex-col ${expanded ? "gap-0.5" : "items-center gap-1"}`}>
          {group.types.map((type) => {
            const entry = NODE_REGISTRY[type];
            const Icon = entry.icon;
            return (
              <button
                key={type}
                aria-label={`添加${entry.label}节点`}
                onClick={(e) => {
                  // 动作完成后立即失焦并清除 tooltip，避免点击后焦点残留导致 tooltip 滞留。
                  e.currentTarget.blur();
                  setHover(null);
                  onAddNode(type);
                }}
                onMouseEnter={() => setHover(type)}
                onMouseLeave={() => setHover((v) => (v === type ? null : v))}
                draggable={!isRunning}
                onDragStart={(e) => {
                  e.dataTransfer.setData("application/ava-node-type", type);
                  e.dataTransfer.effectAllowed = "move";
                }}
                disabled={isRunning || (type === "start" && hasStartNode)}
                className={
                  expanded
                    ? "flex w-full cursor-grab items-center gap-2 rounded-md px-1.5 py-1 text-left text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-40"
                    : "relative flex h-8 w-8 cursor-grab items-center justify-center rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] text-[var(--color-text-secondary)] transition-all hover:bg-[var(--color-accent)]/5 hover:text-[var(--color-text-primary)] active:scale-95 disabled:cursor-not-allowed disabled:opacity-40"
                }
              >
                <Icon size={expanded ? 13 : 14} className={entry.color} />
                {expanded ? (
                  <span className="truncate">{entry.label}</span>
                ) : (
                  /* tooltip 统一动效：延迟 0.3s 防误触发，opacity + 向右 4px 位移（评审报告 5.3）；
                     y:-50% 走 motion 值，避免 inline transform 覆盖 Tailwind 垂直居中类。 */
                  <AnimatePresence>
                    {hover === type && (
                      <motion.span
                        initial={{ opacity: 0, x: -4, y: "-50%" }}
                        animate={{
                          opacity: 1,
                          x: 0,
                          y: "-50%",
                          transition: { delay: 0.3, duration: 0.12, ease: EASE_OUT },
                        }}
                        exit={{
                          opacity: 0,
                          x: -4,
                          y: "-50%",
                          transition: { duration: 0.1 },
                        }}
                        className="pointer-events-none absolute left-full ml-2 top-1/2 z-[var(--z-dropdown)] whitespace-nowrap rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-2 py-1 text-12 text-[var(--color-text-primary)] shadow-lg"
                      >
                        添加{entry.label}节点（可拖拽到画布）
                      </motion.span>
                    )}
                  </AnimatePresence>
                )}
              </button>
            );
          })}
        </div>
      </div>
    ));

  return (
    <Panel position="top-left" className="!m-2">
      <div className="flex items-start gap-1.5">
        <div
          className={`flex flex-col gap-2 surface-card p-1.5 shadow-sm ${expanded ? "w-36" : ""}`}
        >
          {/* 展开/收起切换 */}
          <Tooltip content={expanded ? "收起为工具条" : "展开显示节点名称"} wrapperClassName="inline-flex self-center">
            <button
              onClick={() => setExpanded((v) => !v)}
              aria-label={expanded ? "收起为工具条" : "展开显示节点名称"}
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              {expanded ? <ChevronLeft size={14} /> : <ChevronRight size={14} />}
            </button>
          </Tooltip>
          {renderGroups(NODE_PALETTE_MAIN_GROUPS)}
        </div>
        <div
          className={`flex flex-col gap-2 surface-card p-1.5 shadow-sm ${expanded ? "w-36" : ""}`}
        >
          {/* 创作列头：与主列切换按钮对齐的占位头 */}
          <Tooltip
            content="创作生成节点"
            wrapperClassName={`flex h-7 items-center text-[var(--color-text-tertiary)] ${expanded ? "gap-1 px-1" : "justify-center"}`}
          >
            <div className="flex items-center gap-1">
              <Sparkles size={14} />
              {expanded && (
                <span className="text-10 font-medium tracking-wide">创作</span>
              )}
            </div>
          </Tooltip>
          {renderGroups(NODE_PALETTE_CREATIVE_GROUPS)}
        </div>
      </div>
    </Panel>
  );
}
