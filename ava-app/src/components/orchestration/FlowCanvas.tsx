// 编排流程画布：ReactFlow + 左侧节点面板（分组渐进式披露）。
// 节点/边状态由父组件（useOrchestrationEditor 模式）经 props 注入；
// 连线时按源端口生成 sourceHandle，错误边（__on_error__）特殊着色。
// Phase A 增强：拖拽建节点 / 连线合法性校验（环检测）/ 自定义边 / 复制粘贴。

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, GitGraph, Maximize, Minus, Plus, Sparkles } from "lucide-react";
import { AnimatePresence, motion } from "framer-motion";
import ReactFlow, {
  Background,
  BackgroundVariant,
  MarkerType,
  MiniMap,
  Panel,
  ReactFlowProvider,
  type Connection,
  type Edge,
  type Node,
  type NodeChange,
  type EdgeChange,
  type NodeTypes,
  type EdgeTypes,
  useReactFlow,
  useNodesInitialized,
  useStoreApi,
} from "reactflow";
import "reactflow/dist/style.css";
import type { NodeType } from "../../types/orchestration";
import { useToastStore } from "../../store/toastStore";
import { FlowNode } from "./nodes/FlowNode";
import { CustomEdge } from "./CustomEdge";
import {
  NODE_PALETTE_CREATIVE_GROUPS,
  NODE_PALETTE_MAIN_GROUPS,
  NODE_REGISTRY,
  type NodePaletteGroup,
} from "./nodes/registry";
import { ON_ERROR_PORT } from "../../types/orchestration";
import { EASE_OUT } from "../../constants/motion";
import { Tooltip } from "../common/Tooltip";

/** 所有节点类型共用一个通用节点组件。 */
const nodeTypes: NodeTypes = {
  start: FlowNode,
  end: FlowNode,
  llm: FlowNode,
  agent: FlowNode,
  router: FlowNode,
  semantic_router: FlowNode,
  loop: FlowNode,
  join: FlowNode,
  knowledge_base: FlowNode,
  text_input: FlowNode,
  text_assign: FlowNode,
  image: FlowNode,
  file: FlowNode,
  assign: FlowNode,
  aggregator: FlowNode,
  human_input: FlowNode,
  http: FlowNode,
  error: FlowNode,
  iteration: FlowNode,
  iteration_start: FlowNode,
  // 创作生成家族：12 变体共用 FlowNode（内嵌表单见 CreativeInlineConfig）。
  text_to_image: FlowNode,
  text_image_to_image: FlowNode,
  image_edit: FlowNode,
  text_to_video: FlowNode,
  text_image_to_video: FlowNode,
  reference_to_video: FlowNode,
  video_edit: FlowNode,
  voice_clone: FlowNode,
  text_to_speech: FlowNode,
  music_generation: FlowNode,
  speech_to_text: FlowNode,
  text_process: FlowNode,
  comfy_workflow: FlowNode,
};

const edgeTypes: EdgeTypes = { custom: CustomEdge };

export interface FlowCanvasProps {
  nodes: Node[];
  edges: Edge[];
  onNodesChange: (changes: NodeChange[]) => void;
  onEdgesChange: (changes: EdgeChange[]) => void;
  setNodes: React.Dispatch<React.SetStateAction<Node[]>>;
  setEdges: React.Dispatch<React.SetStateAction<Edge[]>>;
  onNodeSelect: (node: Node | null) => void;
  /** 当前选中的节点 id（用于降噪突出数据流）。 */
  selectedNodeId?: string | null;
  /** 当前运行中的节点 id（自动定位到该节点）。 */
  activeNodeId?: string | null;
  /** 变量面板跳转请求（seq 变化触发居中到目标节点）。 */
  focusRequest?: { nodeId: string; seq: number } | null;
  /** Loop 回边生成开关（连接到 loop.feedback 端口时由调用方标记）。 */
  isRunning?: boolean;
}

/** DFS 环检测：从 target 出发能否经边回到 source。 */
function hasCycle(edges: Edge[], source: string, target: string): boolean {
  const adj = new Map<string, string[]>();
  for (const e of edges) {
    if ((e as Edge & { isBackEdge?: boolean }).isBackEdge) continue; // 回边豁免
    if (!adj.has(e.source)) adj.set(e.source, []);
    adj.get(e.source)!.push(e.target);
  }
  const visited = new Set<string>();
  const stack = [target];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (cur === source) return true;
    if (visited.has(cur)) continue;
    visited.add(cur);
    for (const next of adj.get(cur) ?? []) {
      if (!visited.has(next)) stack.push(next);
    }
  }
  return false;
}

/** 迭代容器默认画幅（新建/加载缺省时使用）。 */
const CONTAINER_DEFAULT_W = 560;
const CONTAINER_DEFAULT_H = 320;
/** 右侧属性面板宽度（PropertyPanel w-72），运行聚焦时按其修正可视中心。 */
const PROPERTY_PANEL_W = 288;
/** 容器自动扩展内边距与最小画幅。 */
const CONTAINER_PAD_X = 48;
const CONTAINER_PAD_Y = 40;
const CONTAINER_MIN_W = 480;
const CONTAINER_MIN_H = 280;

/** 容器内禁止创建的节点类型（开始/结束/迭代不进子图；迭代不支持嵌套，对齐 Dify）。 */
const CONTAINER_BLOCKED_TYPES: ReadonlySet<NodeType> = new Set([
  "start",
  "end",
  "iteration",
  "iteration_start",
]);

/** 容器节点画幅（style 数值优先，回落默认值）。 */
function containerSizeOf(node: Node): { width: number; height: number } {
  const style = node.style as { width?: unknown; height?: unknown } | undefined;
  const readNum = (v: unknown): number | undefined => {
    const n = typeof v === "string" ? Number(v) : v;
    return typeof n === "number" && Number.isFinite(n) && n > 0 ? n : undefined;
  };
  return {
    width: readNum(style?.width) ?? CONTAINER_DEFAULT_W,
    height: readNum(style?.height) ?? CONTAINER_DEFAULT_H,
  };
}

function FlowInner({
  nodes,
  edges,
  onNodesChange,
  onEdgesChange,
  setNodes,
  setEdges,
  onNodeSelect,
  selectedNodeId,
  activeNodeId,
  focusRequest,
  isRunning,
}: FlowCanvasProps) {
  const { screenToFlowPosition, fitView, zoomIn, zoomOut, setCenter, flowToScreenPosition } = useReactFlow();
  const storeApi = useStoreApi();

  // 对齐辅助线（E1）：拖拽节点时与其他节点的边/中轴对齐则显示参考线。
  const [alignGuides, setAlignGuides] = useState<{ horizontal?: number; vertical?: number }>({});
  const ALIGN_THRESHOLD = 6; // 像素容差

  // 左侧节点工具条展开态：收起 = icon-only（hover tooltip），展开 = 显示节点名称。
  const [paletteExpanded, setPaletteExpanded] = useState(false);
  // 工具条 tooltip 受控显隐：纯 CSS hover 在点击后（focus 残留 / WebView hover 卡死）会滞留，
  // 改为 mouseenter/leave + 点击后清除并失焦。
  const [paletteHover, setPaletteHover] = useState<string | null>(null);

  // 计算拖拽节点与其他节点的对齐参考线（基于节点的左/中/右、上/中/下边缘）。
  const computeAlignGuides = useCallback(
    (draggingId: string, pos: { x: number; y: number }) => {
      const internals = storeApi.getState().nodeInternals;
      const measuredOf = (id: string) => {
        const n = internals.get(id);
        return (n as { measured?: { width?: number; height?: number } } | undefined)?.measured;
      };
      const dragM = measuredOf(draggingId);
      if (!dragM) return { horizontal: undefined, vertical: undefined };
      const dragW = dragM.width ?? 224;
      const dragH = dragM.height ?? 80;

      let horizontal: number | undefined;
      let vertical: number | undefined;
      for (const n of nodes) {
        if (n.id === draggingId) continue;
        const m = measuredOf(n.id);
        const w = m?.width ?? 224;
        const h = m?.height ?? 80;
        // 垂直参考线（x 对齐）：左/中/右。
        const dragEdgesX = [pos.x, pos.x + dragW / 2, pos.x + dragW];
        const otherEdgesX = [n.position.x, n.position.x + w / 2, n.position.x + w];
        for (const de of dragEdgesX) {
          for (const oe of otherEdgesX) {
            if (Math.abs(de - oe) <= ALIGN_THRESHOLD) {
              vertical = oe;
              break;
            }
          }
          if (vertical !== undefined) break;
        }
        // 水平参考线（y 对齐）：上/中/下。
        const dragEdgesY = [pos.y, pos.y + dragH / 2, pos.y + dragH];
        const otherEdgesY = [n.position.y, n.position.y + h / 2, n.position.y + h];
        for (const de of dragEdgesY) {
          for (const oe of otherEdgesY) {
            if (Math.abs(de - oe) <= ALIGN_THRESHOLD) {
              horizontal = oe;
              break;
            }
          }
          if (horizontal !== undefined) break;
        }
        if (vertical !== undefined && horizontal !== undefined) break;
      }
      return { horizontal, vertical };
    },
    [nodes, storeApi],
  );

  const handleNodeDrag = useCallback(
    (_: React.MouseEvent, node: Node) => {
      if (isRunning) return;
      const guides = computeAlignGuides(node.id, node.position);
      setAlignGuides(guides);
    },
    [computeAlignGuides, isRunning],
  );

  const handleNodeDragStop = useCallback(() => {
    setAlignGuides({});
  }, []);

  // 会话节点异步加载完成后重新 fitView（初始 fitView 时节点尚未就绪），
  // padding 留白避免节点被左侧节点面板遮挡而无法点击。
  const nodesInitialized = useNodesInitialized();
  const fitted = useRef(false);
  useEffect(() => {
    if (nodesInitialized && !fitted.current) {
      fitted.current = true;
      // 瞬时适配：duration 动画会被 WS 推送引发的节点重建打断，导致视口停在中间态。
      fitView({ padding: 0.25 });
    }
  }, [nodesInitialized, fitView]);

  // 节点绝对位置：子节点 position 为容器内相对坐标，居中定位前换算（容器恒顶层）。
  const absPos = useCallback(
    (id: string): { x: number; y: number } | null => {
      const n = nodes.find((x) => x.id === id);
      if (!n) return null;
      if (!n.parentNode) return n.position;
      const p = nodes.find((x) => x.id === n.parentNode);
      return p ? { x: n.position.x + p.position.x, y: n.position.y + p.position.y } : n.position;
    },
    [nodes],
  );

  // 运行中自动定位：activeNodeId 变化时平滑居中到该节点实测中心。
  // setCenter 以流坐标定位视口中心，不感知节点尺寸，需自行换算节点中心；
  // 右侧属性面板打开时画布可视区右缘内收，居中点相应左移面板宽的一半。
  // 聚焦前归零容器滚动：左侧节点面板高出容器使 .react-flow 可滚，
  // 浏览器 scrollIntoView（点击屏外节点/键盘聚焦）会滚动容器，
  // 令渲染层相对可视区整体偏移，setCenter 的"居中"随之失准。
  const lastActiveRef = useRef<string | null>(null);
  const lastActiveAtRef = useRef(0);
  useEffect(() => {
    if (!activeNodeId) return;
    const now = Date.now();
    if (activeNodeId !== lastActiveRef.current) {
      lastActiveRef.current = activeNodeId;
    } else if (now - lastActiveAtRef.current > 1500) {
      // 同一节点重入：仅在切换后的短窗口内重申聚焦目标，修复 WS 推送
      // 引发的节点重建打断聚焦动画、视口停在中间态的问题（同 fitView
      // 的处理）；窗口外不与用户的平移操作抢视口。
      return;
    }
    lastActiveAtRef.current = now;
    const pos = absPos(activeNodeId);
    if (!pos) return;
    const state = storeApi.getState();
    const m = (state.nodeInternals.get(activeNodeId) as
      | { measured?: { width?: number; height?: number } }
      | undefined)?.measured;
    if (state.domNode) {
      state.domNode.scrollTop = 0;
      state.domNode.scrollLeft = 0;
    }
    const cx = pos.x + (m?.width ?? 224) / 2;
    const cy = pos.y + (m?.height ?? 120) / 2;
    setCenter(cx - (selectedNodeId ? PROPERTY_PANEL_W / 2 : 0), cy, {
      zoom: 1,
      duration: 400,
    });
  }, [activeNodeId, absPos, setCenter, storeApi, selectedNodeId]);

  // 变量面板跳转：focusRequest.seq 变化时居中到目标节点（同一节点重复跳转也生效）。
  const lastFocusSeq = useRef(0);
  useEffect(() => {
    if (!focusRequest || focusRequest.seq === lastFocusSeq.current) return;
    lastFocusSeq.current = focusRequest.seq;
    const pos = absPos(focusRequest.nodeId);
    if (!pos) return;
    const dom = storeApi.getState().domNode;
    if (dom) {
      dom.scrollTop = 0;
      dom.scrollLeft = 0;
    }
    setCenter(pos.x + 112, pos.y + 112, { zoom: 1, duration: 400 });
  }, [focusRequest, absPos, setCenter, storeApi]);

  // 迭代容器自动尺寸：随子节点包围盒放大（只增不减，避免拖拽/测量抖动）。
  useEffect(() => {
    const internals = storeApi.getState().nodeInternals;
    const boxes = new Map<string, { w: number; h: number }>();
    for (const n of nodes) {
      if (!n.parentNode || n.type === "iteration") continue;
      const m = internals.get(n.id) as
        | { measured?: { width?: number; height?: number }; width?: number; height?: number }
        | undefined;
      const w = m?.measured?.width ?? m?.width ?? 224;
      const h = m?.measured?.height ?? m?.height ?? 80;
      const box = boxes.get(n.parentNode) ?? { w: 0, h: 0 };
      box.w = Math.max(box.w, n.position.x + w);
      box.h = Math.max(box.h, n.position.y + h);
      boxes.set(n.parentNode, box);
    }
    if (boxes.size === 0) return;
    // 先在当前 nodes 上试算：仅存在实际增长时才 setNodes——恒返回新数组会
    // 触发「nodes 变化 → effect 重跑 → 再 setNodes」的无限更新循环。
    const grew = new Map<string, { w: number; h: number }>();
    for (const n of nodes) {
      if (n.type !== "iteration") continue;
      const box = boxes.get(n.id);
      if (!box) continue;
      const nextW = Math.max(CONTAINER_MIN_W, Math.ceil(box.w + CONTAINER_PAD_X));
      const nextH = Math.max(CONTAINER_MIN_H, Math.ceil(box.h + CONTAINER_PAD_Y));
      const curW = Number(n.style?.width ?? 0);
      const curH = Number(n.style?.height ?? 0);
      if (nextW <= curW && nextH <= curH) continue;
      grew.set(n.id, { w: nextW, h: nextH });
    }
    if (grew.size === 0) return;
    setNodes((nds) =>
      nds.map((n) => {
        const size = grew.get(n.id);
        return size
          ? { ...n, style: { ...(n.style ?? {}), width: size.w, height: size.h } }
          : n;
      }),
    );
  }, [nodes, setNodes, storeApi]);

  // 删除级联：容器删除时连带删除其子节点；容器保留时禁止删除迭代开始节点
  // （每轮输入注入依赖它，对齐 Dify iteration-start 固定语义）。
  const addToast = useToastStore((s) => s.addToast);
  const handleNodesChange = useCallback(
    (changes: NodeChange[]) => {
      const removes = changes.filter((c) => c.type === "remove");
      if (removes.length === 0) {
        onNodesChange(changes);
        return;
      }
      const ids = new Set(removes.map((c) => c.id));
      let grew = true;
      while (grew) {
        grew = false;
        for (const n of nodes) {
          if (!ids.has(n.id) && n.parentNode && ids.has(n.parentNode)) {
            ids.add(n.id);
            grew = true;
          }
        }
      }
      const blocked = nodes.filter(
        (n) =>
          n.type === "iteration_start" &&
          ids.has(n.id) &&
          (!n.parentNode || !ids.has(n.parentNode)),
      );
      if (blocked.length > 0) {
        for (const n of blocked) ids.delete(n.id);
        addToast("info", "迭代开始节点不可删除", "每个迭代容器需保留一个迭代开始节点。");
      }
      const originalIds = new Set(removes.map((c) => c.id));
      const extra = [...ids].filter((id) => !originalIds.has(id));
      const next = [
        ...changes.filter((c) => !(c.type === "remove" && !ids.has(c.id))),
        ...extra.map((id) => ({ id, type: "remove" } as NodeChange)),
      ];
      onNodesChange(next);
    },
    [nodes, onNodesChange, addToast],
  );

  // 选中降噪：选中节点时高亮相连边、dim 无关节点（通过 style opacity 实现，不破坏布局）。
  const dimmedIds = useMemo(() => {
    if (!selectedNodeId) return null;
    const dimmed = new Set<string>();
    // 计算选中节点的直接上下游。
    const related = new Set<string>([selectedNodeId]);
    for (const e of edges) {
      if (e.source === selectedNodeId || e.target === selectedNodeId) {
        related.add(e.source);
        related.add(e.target);
      }
    }
    // 二级：相关节点的相邻节点（更宽的数据流范围）。
    const related2 = new Set(related);
    for (const e of edges) {
      if (related.has(e.source) || related.has(e.target)) {
        related2.add(e.source);
        related2.add(e.target);
      }
    }
    for (const n of nodes) {
      if (!related2.has(n.id)) dimmed.add(n.id);
    }
    return dimmed;
  }, [selectedNodeId, nodes, edges]);

  // 连线合法性校验：环检测 + 子图边界（同层连线）。
  const isValidConnection = useCallback(
    (conn: Connection | Edge) => {
      const c = conn as Connection;
      if (!c.source || !c.target) return false;
      if (c.source === c.target) return false;
      // 子图边界：边两端必须同层（顶层↔顶层 / 同一容器内），禁止跨层级连线
      // （容器子图数据只经变量引用与容器端口进出，对齐 Dify）。
      const parentOf = (id: string) => nodes.find((n) => n.id === id)?.parentNode ?? null;
      if (parentOf(c.source) !== parentOf(c.target)) return false;
      // 防重复：同一 sourceHandle → target 已有连线则拒绝。
      const dup = edges.some(
        (e) =>
          e.source === c.source &&
          e.sourceHandle === (c.sourceHandle ?? undefined) &&
          e.target === c.target,
      );
      if (dup) return false;
      // 环检测（回边豁免由 handleConnect 标记，此处仍拦截普通回边成环）。
      return !hasCycle(edges, c.source, c.target);
    },
    [nodes, edges],
  );

  const onConnect = useCallback(
    (params: Connection | Edge) => {
      const conn = params as Connection;
      // Loop 回边：source 为 loop 节点的 back 端口。
      const sourceNode = nodes.find((n) => n.id === conn.source);
      const isBackEdge = sourceNode?.type === "loop" && conn.sourceHandle === "back";
      const stroke =
        conn.sourceHandle === ON_ERROR_PORT
          ? "var(--color-error)"
          : isBackEdge
            ? "var(--color-warning)"
            : "var(--color-accent)";
      setEdges((eds: Edge[]) =>
        eds.concat({
          id: `e_${conn.source}_${conn.sourceHandle ?? "out"}_${conn.target}_${Date.now()}`,
          source: conn.source,
          target: conn.target,
          sourceHandle: conn.sourceHandle ?? undefined,
          targetHandle: conn.targetHandle ?? undefined,
          type: "custom",
          animated: true,
          style: { stroke, strokeWidth: 1.5, strokeDasharray: isBackEdge ? "5 3" : undefined },
          markerEnd: { type: MarkerType.ArrowClosed, color: stroke },
          // isBackEdge 为自定义扩展字段（保存时序列化为 is_back_edge）。
          ...(isBackEdge ? { isBackEdge } : {}),
        } as Edge),
      );
    },
    [nodes, setEdges],
  );

  // Start 唯一（对齐 Dify「已有 Start 即不可再添加」的画布拦截）：面板/拖拽/
  // 粘贴统一在此兜底；后端 validate_graph 同样拒绝（双保险）。
  const hasStartNode = nodes.some((n) => n.type === "start");

  const handleAddNode = useCallback(
    (type: NodeType, position?: { x: number; y: number }, parentId?: string) => {
      if (type === "start" && nodes.some((n) => n.type === "start")) return;
      const registry = NODE_REGISTRY[type];
      const id = `${type}_${Date.now()}`;
      setNodes((nds: Node[]) => {
        const base: Node = {
          id,
          type,
          // 拖拽入画布时用鼠标位置；否则级联偏移避免堆叠在画布中心。
          position:
            position ??
            screenToFlowPosition({
              x: window.innerWidth / 2 + (nds.length % 8) * 28,
              y: window.innerHeight / 2 + (nds.length % 8) * 28,
            }),
          data: {
            label: registry.label,
            type,
            status: "pending",
            config: {},
          },
        };
        // 迭代容器：附加默认画幅，并自动创建 iteration_start 子节点（对齐 Dify）。
        if (type === "iteration" && !parentId) {
          return nds.concat(
            { ...base, style: { width: CONTAINER_DEFAULT_W, height: CONTAINER_DEFAULT_H } },
            {
              id: `iteration_start_${Date.now()}`,
              type: "iteration_start",
              parentNode: id,
              extent: "parent",
              position: { x: 32, y: 64 },
              data: {
                label: NODE_REGISTRY.iteration_start.label,
                type: "iteration_start",
                status: "pending",
                config: {},
              },
            },
          );
        }
        // 指定容器宿主（面板拖入容器内）：子节点相对坐标 + 拖拽约束在容器内。
        return nds.concat(parentId ? { ...base, parentNode: parentId, extent: "parent" } : base);
      });
    },
    [nodes, screenToFlowPosition, setNodes],
  );

  // 工具条分组渲染（主列/创作列共用）：icon-only + hover tooltip，或展开显示名称。
  const renderPaletteGroups = (groups: NodePaletteGroup[]) =>
    groups.map((group) => (
      <div key={group.title}>
        <div
          className={`pb-1 pt-0.5 text-10 font-medium tracking-wide text-[var(--color-text-tertiary)] ${paletteExpanded ? "px-1 text-left" : "text-center"}`}
        >
          {group.title}
        </div>
        <div className={`flex flex-col ${paletteExpanded ? "gap-0.5" : "items-center gap-1"}`}>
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
                  setPaletteHover(null);
                  handleAddNode(type);
                }}
                onMouseEnter={() => setPaletteHover(type)}
                onMouseLeave={() => setPaletteHover((v) => (v === type ? null : v))}
                draggable={!isRunning}
                onDragStart={(e) => {
                  e.dataTransfer.setData("application/ava-node-type", type);
                  e.dataTransfer.effectAllowed = "move";
                }}
                disabled={isRunning || (type === "start" && hasStartNode)}
                className={
                  paletteExpanded
                    ? "flex w-full cursor-grab items-center gap-2 rounded-md px-1.5 py-1 text-left text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-40"
                    : "relative flex h-8 w-8 cursor-grab items-center justify-center rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] text-[var(--color-text-secondary)] transition-all hover:bg-[var(--color-accent)]/5 hover:text-[var(--color-text-primary)] active:scale-95 disabled:cursor-not-allowed disabled:opacity-40"
                }
              >
                <Icon size={paletteExpanded ? 13 : 14} className={entry.color} />
                {paletteExpanded ? (
                  <span className="truncate">{entry.label}</span>
                ) : (
                  /* tooltip 统一动效：延迟 0.3s 防误触发，opacity + 向右 4px 位移（评审报告 5.3）；
                     y:-50% 走 motion 值，避免 inline transform 覆盖 Tailwind 垂直居中类。 */
                  <AnimatePresence>
                    {paletteHover === type && (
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

  // 拖拽建节点：从左侧面板拖拽到画布，在鼠标位置创建；落点在迭代容器内
  // （且类型允许）时创建为该容器的子节点。
  const onDragOver = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
  }, []);

  const onDrop = useCallback(
    (e: React.DragEvent) => {
      e.preventDefault();
      const type = e.dataTransfer.getData("application/ava-node-type") as NodeType;
      if (!type || !NODE_REGISTRY[type] || isRunning) return;
      const pos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
      const host = nodes.find((n) => {
        if (n.type !== "iteration") return false;
        const { width, height } = containerSizeOf(n);
        return (
          pos.x >= n.position.x &&
          pos.x <= n.position.x + width &&
          pos.y >= n.position.y &&
          pos.y <= n.position.y + height
        );
      });
      if (host && !CONTAINER_BLOCKED_TYPES.has(type)) {
        handleAddNode(type, { x: pos.x - host.position.x, y: pos.y - host.position.y }, host.id);
        return;
      }
      handleAddNode(type, pos);
    },
    [screenToFlowPosition, handleAddNode, isRunning, nodes],
  );

  // 复制/粘贴节点（容器复制级联子节点；单独选中的子节点粘贴后落为顶层）。
  const copyRef = useRef<{ nodes: Node[]; edges: Edge[] } | null>(null);
  const handleCopy = useCallback(() => {
    const selected = nodes.filter((n) => n.selected);
    if (selected.length === 0) return;
    // 级联：容器被复制时连带其子节点（避免复制出的容器悬空）。
    const ids = new Set(selected.map((n) => n.id));
    let grew = true;
    while (grew) {
      grew = false;
      for (const n of nodes) {
        if (!ids.has(n.id) && n.parentNode && ids.has(n.parentNode)) {
          ids.add(n.id);
          grew = true;
        }
      }
    }
    const copyNodes = nodes.filter((n) => ids.has(n.id) && (n.selected || !!n.parentNode));
    copyRef.current = {
      nodes: copyNodes,
      edges: edges.filter((e) => ids.has(e.source) && ids.has(e.target)),
    };
  }, [nodes, edges]);

  const handlePaste = useCallback(() => {
    const clip = copyRef.current;
    if (!clip || isRunning) return;
    // Start 唯一：画布已有 Start 时，剪贴板中的 Start 节点跳过（其余照常）。
    const pasteNodes = nodes.some((n) => n.type === "start")
      ? clip.nodes.filter((n) => n.type !== "start")
      : clip.nodes;
    if (pasteNodes.length === 0) return;
    // 先建全量 id 映射（父子顺序不定），再映射节点：子节点 parentId 指向的
    // 容器未随复制时回落为顶层节点。
    const idMap = new Map<string, string>();
    for (const n of pasteNodes) {
      idMap.set(n.id, `${n.data.type}_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`);
    }
    const newNodes = pasteNodes.map((n) => {
      const newId = idMap.get(n.id)!;
      const newParentId = n.parentNode ? idMap.get(n.parentNode) : undefined;
      return {
        ...n,
        id: newId,
        selected: true,
        position: { x: n.position.x + 40, y: n.position.y + 40 },
        parentNode: newParentId,
        extent: newParentId ? ("parent" as const) : undefined,
        data: { ...n.data, status: "pending" },
      };
    });
    const newEdges = clip.edges
      .map((e) => {
        const s = idMap.get(e.source);
        const t = idMap.get(e.target);
        if (!s || !t) return null;
        return { ...e, id: `e_${s}_${t}_${Date.now()}`, source: s, target: t };
      })
      .filter((e): e is Edge => e !== null);
    setNodes((nds) => [...nds, ...newNodes]);
    setEdges((eds) => [...eds, ...newEdges]);
  }, [copyRef, nodes, setNodes, setEdges, isRunning]);

  // 快捷键：Ctrl+C / Ctrl+V。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (!mod) return;
      const key = e.key.toLowerCase();
      if (key === "c" && !e.shiftKey) {
        handleCopy();
      } else if (key === "v") {
        handlePaste();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleCopy, handlePaste]);

  return (
    <ReactFlow
      nodes={nodes.map((n) =>
        selectedNodeId && dimmedIds?.has(n.id)
          ? { ...n, style: { ...(n.style ?? {}), opacity: 0.25, transition: "opacity 0.2s" } }
          : selectedNodeId
            ? { ...n, style: { ...(n.style ?? {}), opacity: 1, transition: "opacity 0.2s" } }
            : n,
      )}
      edges={edges}
      nodeTypes={nodeTypes}
      edgeTypes={edgeTypes}
      onNodesChange={handleNodesChange}
      onEdgesChange={onEdgesChange}
      onConnect={onConnect}
      isValidConnection={isValidConnection}
      onDrop={onDrop}
      onDragOver={onDragOver}
      onNodeClick={(_, node) => onNodeSelect(node)}
      onPaneClick={() => onNodeSelect(null)}
      onNodeDrag={handleNodeDrag}
      onNodeDragStop={handleNodeDragStop}
      deleteKeyCode={["Backspace", "Delete"]}
      fitView
      fitViewOptions={{ padding: 0.25 }}
    >
      <Background variant={BackgroundVariant.Dots} gap={20} size={1} color="var(--color-border-default)" />
      {/* 画布控制条（横向，左下角；自绘对齐工具条风格。left-16 右移避开左侧节点工具条） */}
      <Panel position="bottom-left" className="!m-2 !left-16">
        <div className="flex items-center gap-0.5 surface-card p-0.5 shadow-sm">
          <Tooltip content="放大">
            <button
              onClick={() => zoomIn({ duration: 150 })}
              aria-label="放大"
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <Plus size={14} />
            </button>
          </Tooltip>
          <Tooltip content="缩小">
            <button
              onClick={() => zoomOut({ duration: 150 })}
              aria-label="缩小"
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <Minus size={14} />
            </button>
          </Tooltip>
          <Tooltip content="适应画布">
            <button
              onClick={() => fitView({ duration: 150, padding: 0.25 })}
              aria-label="适应画布"
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <Maximize size={14} />
            </button>
          </Tooltip>
        </div>
      </Panel>

      {/* 对齐辅助线（E1）：拖拽时显示，与节点边缘/中轴对齐 */}
      {alignGuides.vertical !== undefined && (
        <div
          className="pointer-events-none absolute top-0 bottom-0 z-[100] w-px bg-[var(--color-accent)]"
          style={{ left: flowToScreenPosition({ x: alignGuides.vertical, y: 0 }).x }}
        />
      )}
      {alignGuides.horizontal !== undefined && (
        <div
          className="pointer-events-none absolute left-0 right-0 z-[100] h-px bg-[var(--color-accent)]"
          style={{ top: flowToScreenPosition({ x: 0, y: alignGuides.horizontal }).y }}
        />
      )}
      <MiniMap
        nodeColor={() => "var(--color-accent)"}
        maskColor="rgba(0,0,0,0.06)"
        className="!border !border-[var(--color-border-subtle)] !bg-[var(--color-bg-settings-card)]"
      />

      {/* 左侧节点工具条：主列（流程/执行/逻辑/数据/扩展）+ 创作列（图像/视频/音频/文本）
          两列并排，避免单列过长。默认 icon-only，hover tooltip；顶部按钮可展开为带名称面板。 */}
      <Panel position="top-left" className="!m-2">
        <div className="flex items-start gap-1.5">
          <div
            className={`flex flex-col gap-2 surface-card p-1.5 shadow-sm ${paletteExpanded ? "w-36" : ""}`}
          >
            {/* 展开/收起切换 */}
            <Tooltip content={paletteExpanded ? "收起为工具条" : "展开显示节点名称"} wrapperClassName="inline-flex self-center">
              <button
                onClick={() => setPaletteExpanded((v) => !v)}
                aria-label={paletteExpanded ? "收起为工具条" : "展开显示节点名称"}
                className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                {paletteExpanded ? <ChevronLeft size={14} /> : <ChevronRight size={14} />}
              </button>
            </Tooltip>
            {renderPaletteGroups(NODE_PALETTE_MAIN_GROUPS)}
          </div>
          <div
            className={`flex flex-col gap-2 surface-card p-1.5 shadow-sm ${paletteExpanded ? "w-36" : ""}`}
          >
            {/* 创作列头：与主列切换按钮对齐的占位头 */}
            <Tooltip
              content="创作生成节点"
              wrapperClassName={`flex h-7 items-center text-[var(--color-text-tertiary)] ${paletteExpanded ? "gap-1 px-1" : "justify-center"}`}
            >
              <div className="flex items-center gap-1">
                <Sparkles size={14} />
                {paletteExpanded && (
                  <span className="text-10 font-medium tracking-wide">创作</span>
                )}
              </div>
            </Tooltip>
            {renderPaletteGroups(NODE_PALETTE_CREATIVE_GROUPS)}
          </div>
        </div>
      </Panel>

      {/* 空态：画布无节点时居中引导（E2） */}
      {nodes.length === 0 && !isRunning && (
        <div className="pointer-events-none absolute inset-0 z-[5] flex items-center justify-center">
          <div className="flex max-w-xs flex-col items-center gap-2 rounded-xl border border-dashed border-[var(--color-border-default)] bg-[var(--color-bg-settings)]/60 px-8 py-7 text-center">
            <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
              <GitGraph size={20} />
            </div>
            <div className="text-13 font-semibold text-[var(--color-text-primary)]">
              从左侧添加节点开始
            </div>
            <div className="text-11 leading-relaxed text-[var(--color-text-tertiary)]">
              拖拽「开始」「结束」及各类处理节点到画布，或点击节点直接添加，然后连接它们以搭建编排流程。
            </div>
          </div>
        </div>
      )}

      {/* 底部运行提示 */}
      {isRunning && (
        <Panel position="bottom-center" className="!m-2">
          <div className="rounded-full bg-[var(--color-info-subtle)] px-3 py-1 text-11 font-semibold text-[var(--color-info)]">
            图执行中，编辑已锁定
          </div>
        </Panel>
      )}
    </ReactFlow>
  );
}

export function FlowCanvas(props: FlowCanvasProps) {
  return (
    <div className="h-full w-full">
      <ReactFlowProvider>
        <FlowInner {...props} />
      </ReactFlowProvider>
    </div>
  );
}
