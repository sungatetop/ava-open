// 编排画布自定义边：贝塞尔曲线 + 运行态着色 + 渐变表达数据流方向 + 边中点插节点。
// 颜色优先级：选中（accent 加粗）> 运行渐变 > 边自身 style.stroke（错误/回边）。
// 边上插入节点（D3）：边中点悬浮显示 `+`，点击弹出节点类型选择器，插入后自动重连。

import { memo, useCallback, useState } from "react";
import { createPortal } from "react-dom";
import { Plus } from "lucide-react";
import {
  BaseEdge,
  getBezierPath,
  MarkerType,
  useReactFlow,
  useStore,
  type EdgeProps,
} from "reactflow";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import { NODE_PALETTE_GROUPS, NODE_REGISTRY } from "./nodes/registry";
import { Tooltip } from "../common/Tooltip";

interface CustomEdgeData {
  isBackEdge?: boolean;
}

function CustomEdgeInner(props: EdgeProps) {
  const {
    id,
    source,
    target,
    sourceX,
    sourceY,
    targetX,
    targetY,
    sourcePosition,
    targetPosition,
    selected,
    sourceHandleId,
    targetHandleId,
    // React Flow 解析后的 marker url（由 edge.markerEnd 生成），直接透传 BaseEdge。
    markerEnd,
    style: edgeStyle,
  } = props;
  const [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
    curvature: 0.16,
  });

  const edgeData = (props.data ?? {}) as CustomEdgeData;
  const isBackEdge = edgeData.isBackEdge ?? false;

  // 用源/目标节点运行态推导边状态（selector 返回 string 原始值，避免对象引用引发无限重渲染）。
  const sourceStatus = useStore((s) => s.nodeInternals.get(source)?.data?.status ?? "pending");
  const targetStatus = useStore((s) => s.nodeInternals.get(target)?.data?.status ?? "pending");

  const { flowToScreenPosition, setNodes, setEdges } = useReactFlow();
  const nodeMetadata = useOrchestrationStore((s) => s.nodeMetadata);
  const isRunning = useOrchestrationStore((s) => s.currentSession?.status === "running");
  // Start 唯一（对齐 Dify「已有 Start 即不可再添加」）：画布已有 Start 时禁用插入项。
  const hasStartNode = useStore((s) =>
    [...s.nodeInternals.values()].some((n) => n.type === "start"),
  );
  const [insertMenu, setInsertMenu] = useState<{ x: number; y: number } | null>(null);

  // 渐变 id（源成功 → 目标）：仅当源已成功且目标正运行/已完成时启用。
  const gradientId = `edge_grad_${id}`;
  const showGradient = sourceStatus === "completed" && (targetStatus === "completed" || targetStatus === "running");
  const failed = sourceStatus === "failed" && targetStatus !== "running" && targetStatus !== "completed";

  // 边自身 style.stroke（错误边 / 回边显式着色）优先；其次运行渐变；最后默认 accent。
  const edgeStroke = (edgeStyle?.stroke as string | undefined)?.trim();
  const stroke = edgeStroke
    ? edgeStroke
    : failed
      ? "var(--color-error)"
      : showGradient
        ? `url(#${gradientId})`
        : "var(--color-accent)";
  const markerColor = edgeStroke
    ? edgeStroke
    : failed
      ? "var(--color-error)"
      : "var(--color-accent)";
  const strokeWidth = selected ? 2.5 : 1.5;
  const dashArray = isBackEdge ? "5 3" : undefined;

  // 边上插入节点：在边中点创建新节点，并把原边重连为 source→new→target（保留端口）。
  const handleInsert = useCallback(
    (type: string) => {
      setInsertMenu(null);
      if (type === "start" && hasStartNode) return;
      const registry = NODE_REGISTRY[type as keyof typeof NODE_REGISTRY];
      if (!registry) return;
      const newId = `${type}_${Date.now()}`;
      const meta = nodeMetadata[type as keyof typeof nodeMetadata];
      const inPort = meta?.inputs?.[0]?.name ?? "in";
      const outPort = meta?.outputs?.[0]?.name ?? "out";
      // 节点宽 224 / 高约 80，偏移使新节点中心落在边中点。
      const position = { x: labelX - 112, y: labelY - 40 };
      setNodes((nds) =>
        nds.concat({
          id: newId,
          type,
          position,
          data: { label: registry.label, type, status: "pending", config: {} },
        }),
      );
      setEdges((eds) => {
        const rest = eds.filter((e) => e.id !== id);
        const incoming = {
          id: `e_${source}_${newId}_${Date.now()}`,
          source,
          target: newId,
          sourceHandle: sourceHandleId ?? undefined,
          targetHandle: inPort,
          type: "custom",
          animated: true,
          style: edgeStyle,
          markerEnd: { type: MarkerType.ArrowClosed, color: markerColor },
        };
        const outgoing = {
          id: `e_${newId}_${target}_${Date.now()}`,
          source: newId,
          target,
          sourceHandle: outPort,
          targetHandle: targetHandleId ?? undefined,
          type: "custom",
          animated: true,
          style: edgeStyle,
          markerEnd: { type: MarkerType.ArrowClosed, color: markerColor },
        };
        return [...rest, incoming, outgoing];
      });
    },
    [id, source, target, sourceHandleId, targetHandleId, labelX, labelY, nodeMetadata, hasStartNode, setNodes, setEdges, edgeStyle, markerColor],
  );

  // 边中点 → 屏幕坐标（固定定位弹层）。
  const openInsertMenu = useCallback(() => {
    const p = flowToScreenPosition({ x: labelX, y: labelY });
    setInsertMenu({ x: p.x, y: p.y });
  }, [flowToScreenPosition, labelX, labelY]);

  return (
    <>
      {showGradient && (
        <defs>
          <linearGradient id={gradientId} x1="0%" y1="0%" x2="100%" y2="0%">
            <stop offset="0%" stopColor="var(--color-accent)" />
            <stop offset="100%" stopColor="var(--color-success)" />
          </linearGradient>
        </defs>
      )}
      <BaseEdge
        id={id}
        path={edgePath}
        style={{
          stroke,
          strokeWidth,
          strokeDasharray: dashArray,
          opacity: failed ? 1 : 0.85,
        }}
        markerEnd={markerEnd}
        interactionWidth={20}
      />
      {!isRunning && (
        <g>
          <foreignObject
            x={labelX - 9}
            y={labelY - 9}
            width={18}
            height={18}
            className="overflow-visible"
          >
            <Tooltip content="在此插入节点">
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  openInsertMenu();
                }}
                aria-label="在此插入节点"
                className="edge-insert-btn flex h-[18px] w-[18px] items-center justify-center rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)] text-[var(--color-text-tertiary)] opacity-0 shadow-sm transition-all hover:text-[var(--color-accent)]"
              >
                <Plus size={11} />
              </button>
            </Tooltip>
          </foreignObject>
        </g>
      )}

      {/* 节点类型选择弹层（fixed 定位，portal 渲染） */}
      {insertMenu &&
        createPortal(
          <div
            className="fixed z-[var(--z-tooltip)] max-h-72 w-40 overflow-y-auto surface-card p-1 shadow-lg"
            style={{ left: insertMenu.x, top: insertMenu.y }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="px-2 py-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
              插入节点
            </div>
            {NODE_PALETTE_GROUPS.map((group) => (
              <div key={group.title} className="mb-0.5">
                <div className="px-2 pb-0.5 pt-1 text-10 text-[var(--color-text-tertiary)]">
                  {group.title}
                </div>
                {group.types.map((type) => {
                  const entry = NODE_REGISTRY[type];
                  const Icon = entry.icon;
                  const blocked = type === "start" && hasStartNode;
                  return (
                    <button
                      key={type}
                      type="button"
                      disabled={blocked}
                      onClick={() => handleInsert(type)}
                      className="flex w-full items-center gap-2 rounded px-2 py-1 text-left text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent"
                    >
                      <Icon size={13} className={entry.color} />
                      <span>{entry.label}</span>
                      {blocked && <span className="ml-auto text-10 text-[var(--color-text-tertiary)]">已存在</span>}
                    </button>
                  );
                })}
              </div>
            ))}
          </div>,
          document.body,
        )}
    </>
  );
}

export const CustomEdge = memo(CustomEdgeInner);
