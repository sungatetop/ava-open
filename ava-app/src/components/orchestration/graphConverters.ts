// 编排图 ↔ ReactFlow 双向转换与运行态合并工具（从 OrchestrationView 纯移动拆出，
// P1-2 文件规模治理）：画布结构同步、创建/保存、运行态按 node_id 打补丁共用。

import { MarkerType, type Edge, type Node } from "reactflow";
import type {
  EnvVar,
  FlowNodeData,
  OrchestrationGraph,
  OrchestrationSession,
  RunState,
} from "../../types/orchestration";

/** 运行态 → 节点运行字段（定义/运行合并视图；runState 为 null 时全部重置 pending）。 */
export function runtimeOf(runState: RunState | null, nodeId: string): Partial<FlowNodeData> {
  if (!runState) {
    return {
      status: "pending",
      error: null,
      result: null,
      iteration: undefined,
      duration_ms: undefined,
      usage: undefined,
    };
  }
  return {
    status: runState.node_status[nodeId] ?? "pending",
    error: runState.node_errors[nodeId] ?? null,
    result: runState.node_outputs[nodeId] ?? null,
    iteration: runState.iterations[nodeId],
    duration_ms: runState.node_durations_ms[nodeId],
    usage: runState.node_usage[nodeId],
  };
}

/** 运行墙钟时长（started → finished|now），无法解析返回 null。 */
export function runDurationMs(runState: RunState): number | null {
  if (!runState.started_at) return null;
  const start = Date.parse(runState.started_at);
  if (Number.isNaN(start)) return null;
  const end = runState.finished_at ? Date.parse(runState.finished_at) : Date.now();
  return Math.max(0, (Number.isNaN(end) ? Date.now() : end) - start);
}

/** 迭代容器默认画幅（config 未持久化尺寸时的缺省值，与 FlowCanvas 常量对齐）。 */
const CONTAINER_DEFAULT_W = 560;
const CONTAINER_DEFAULT_H = 320;

/** 迭代容器画幅（config.width/height 持久化值 → ReactFlow style）。 */
export function containerStyleOf(config?: Record<string, unknown> | null): React.CSSProperties {
  const readNum = (v: unknown, fallback: number): number =>
    typeof v === "number" && Number.isFinite(v) && v > 0 ? v : fallback;
  return {
    width: readNum(config?.width, CONTAINER_DEFAULT_W),
    height: readNum(config?.height, CONTAINER_DEFAULT_H),
  };
}

/** 后端图 → ReactFlow 节点/边（定义态 + 运行态合并）。 */
export function toFlow(
  session: OrchestrationSession,
  runState: RunState | null,
): { nodes: Node[]; edges: Edge[] } {
  return {
    nodes: session.graph.nodes.map((n) => ({
      id: n.id,
      type: n.node_type,
      position: n.position,
      parentNode: n.parent_id ?? undefined,
      extent: n.parent_id ? ("parent" as const) : undefined,
      style: n.node_type === "iteration" ? containerStyleOf(n.config) : undefined,
      data: {
        label: n.label,
        type: n.node_type,
        config: n.config,
        ...runtimeOf(runState, n.id),
      } satisfies FlowNodeData,
    })),
    edges: session.graph.edges.map((e) => ({
      id: e.id,
      source: e.source,
      target: e.target,
      label: e.label ?? undefined,
      sourceHandle: e.source_port ?? undefined,
      targetHandle: e.target_port ?? undefined,
      isBackEdge: e.is_back_edge ?? undefined,
      type: "custom",
      animated: true,
      markerEnd: {
        type: MarkerType.ArrowClosed,
        color:
          e.source_port === "__on_error__"
            ? "var(--color-error)"
            : e.is_back_edge
              ? "var(--color-warning)"
              : "var(--color-accent)",
      },
      style: {
        stroke:
          e.source_port === "__on_error__"
            ? "var(--color-error)"
            : e.is_back_edge
              ? "var(--color-warning)"
              : "var(--color-accent)",
        strokeWidth: 1.5,
        strokeDasharray: e.is_back_edge ? "5 3" : undefined,
      },
    })),
  };
}

/** ReactFlow 节点/边 → 后端图（保存：**只写定义态**，运行状态不入图）。 */
export function toGraph(
  nodes: Node[],
  edges: Edge[],
  version: number,
  environmentVariables: EnvVar[],
): OrchestrationGraph {
  return {
    version,
    nodes: nodes.map((n) => {
      const d = n.data as FlowNodeData;
      const config: Record<string, unknown> = { ...((d.config ?? {}) as Record<string, unknown>) };
      if (d.type === "iteration") {
        // 容器画幅随保存持久化（ReactFlow style 为权威，自动尺寸写入后回读）。
        const style = n.style as { width?: unknown; height?: unknown } | undefined;
        const readNum = (v: unknown, fallback: number): number => {
          const num = typeof v === "string" ? Number(v) : v;
          return typeof num === "number" && Number.isFinite(num) && num > 0 ? num : fallback;
        };
        config.width = readNum(style?.width, CONTAINER_DEFAULT_W);
        config.height = readNum(style?.height, CONTAINER_DEFAULT_H);
      }
      return {
        id: n.id,
        node_type: d.type,
        label: d.label,
        config,
        position: n.position,
        parent_id: n.parentNode ?? null,
      };
    }),
    edges: edges.map((e) => ({
      id: e.id,
      source: e.source,
      target: e.target,
      label: typeof e.label === "string" ? e.label : null,
      source_port: e.sourceHandle ?? null,
      target_port: e.targetHandle ?? null,
      is_back_edge: (e as Edge & { isBackEdge?: boolean }).isBackEdge ?? null,
    })),
    environment_variables: environmentVariables,
  };
}
