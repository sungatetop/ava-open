// 智能体编排主视图：list（会话列表）/ editor（画布编辑器）双模式。
// - list：SessionList（选择 / 新建）
// - editor：顶部工具栏（返回 / 名称 / 保存 / 运行 / 停止 + 进度 + run 摘要）+ FlowCanvas + PropertyPanel
// 状态同步：session（定义态）重建画布结构；runState（运行态）按 node_id 打补丁，保留布局。

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronLeft,
  Download,
  History,
  Loader2,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Redo2,
  Rocket,
  Save,
  Square,
  Undo2,
  Variable,
  Zap,
} from "lucide-react";
import { AnimatePresence, motion } from "framer-motion";
import { MarkerType, useEdgesState, useNodesState, type Edge, type Node } from "reactflow";
import { orchestrationApi } from "../../api/orchestration";
import { useHistory } from "../../hooks/useHistory";
import { AwaitingInputCard } from "./AwaitingInputCard";
import { FlowCanvas } from "./FlowCanvas";
import { Tooltip } from "../common/Tooltip";
import { EnvVarsDialog } from "./EnvVarsDialog";
import { PropertyPanel } from "./panels/PropertyPanel";
import { RunHistoryDrawer } from "./RunHistoryDrawer";
import { RunInputsDialog } from "./RunInputsDialog";
import { SessionList } from "./SessionList";
import { VersionHistoryDrawer } from "./VersionHistoryDrawer";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import { useToastStore } from "../../store/toastStore";
import { fmtDuration } from "../../utils/duration";
import { EASE_OUT } from "../../constants/motion";
import type {
  EnvVar,
  FlowNodeData,
  OrchestrationGraph,
  OrchestrationSession,
  RunInputs,
  RunState,
  SessionSummary,
  StartVariableDef,
} from "../../types/orchestration";

/** 运行态 → 节点运行字段（定义/运行合并视图；runState 为 null 时全部重置 pending）。 */
function runtimeOf(runState: RunState | null, nodeId: string): Partial<FlowNodeData> {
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
function runDurationMs(runState: RunState): number | null {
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
function containerStyleOf(config?: Record<string, unknown> | null): React.CSSProperties {
  const readNum = (v: unknown, fallback: number): number =>
    typeof v === "number" && Number.isFinite(v) && v > 0 ? v : fallback;
  return {
    width: readNum(config?.width, CONTAINER_DEFAULT_W),
    height: readNum(config?.height, CONTAINER_DEFAULT_H),
  };
}

/** 后端图 → ReactFlow 节点/边（定义态 + 运行态合并）。 */
function toFlow(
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
function toGraph(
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

interface OrchestrationViewProps {
  isSidebarCollapsed?: boolean;
  onToggleSidebar?: () => void;
}

export function OrchestrationView({ isSidebarCollapsed, onToggleSidebar }: OrchestrationViewProps) {
  const [viewMode, setViewMode] = useState<"list" | "editor">("list");
  const [nodes, setNodes, onNodesChange] = useNodesState([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  /** 变量面板跳转请求（seq 触发 FlowCanvas 居中到目标节点）。 */
  const [focusRequest, setFocusRequest] = useState<{ nodeId: string; seq: number } | null>(null);
  const [sessionName, setSessionName] = useState("未命名编排");
  const [historyOpen, setHistoryOpen] = useState(false);
  // 版本历史抽屉（发布快照列表 / 查看 / 回滚）。
  const [versionsOpen, setVersionsOpen] = useState(false);
  // 运行入参弹窗（Start 节点声明了输入变量时，运行前收集变量值）。
  const [inputsOpen, setInputsOpen] = useState(false);
  // 调用（invoke）入参弹窗：按发布时的 input_schema 收集（对齐 Dify 调用已发布版本）。
  const [invokeOpen, setInvokeOpen] = useState(false);
  const [invoking, setInvoking] = useState(false);
  // 发布进行中标记（按钮 loading）。
  const [publishing, setPublishing] = useState(false);
  // 图级环境变量编辑弹窗（草稿在弹窗内快照，确认后随图保存）。
  const [envOpen, setEnvOpen] = useState(false);
  const [envVars, setEnvVars] = useState<EnvVar[]>([]);

  // 历史栈（undo/redo）：记录 nodes+edges 快照。
  const { push: pushHistory, undo, redo, canUndo, canRedo } = useHistory({ nodes: [], edges: [] });
  // 最近一次画布结构引用（防抖提交历史）。
  const lastSnapshotRef = useRef<{ nodes: Node[]; edges: Edge[] }>({ nodes: [], edges: [] });
  const historyTimer = useRef<number | null>(null);

  // 画布结构变化 → 防抖提交历史快照（避免拖拽/连线过程中的连续提交）。
  useEffect(() => {
    lastSnapshotRef.current = { nodes, edges };
    if (historyTimer.current !== null) return;
    historyTimer.current = window.setTimeout(() => {
      historyTimer.current = null;
      pushHistory(lastSnapshotRef.current);
    }, 600);
    return () => {
      if (historyTimer.current !== null) {
        window.clearTimeout(historyTimer.current);
        historyTimer.current = null;
      }
    };
  }, [nodes, edges, pushHistory]);

  const handleUndo = useCallback(() => {
    const snap = undo();
    if (snap) {
      setNodes(snap.nodes);
      setEdges(snap.edges);
    }
  }, [undo, setNodes, setEdges]);

  const handleRedo = useCallback(() => {
    const snap = redo();
    if (snap) {
      setNodes(snap.nodes);
      setEdges(snap.edges);
    }
  }, [redo, setNodes, setEdges]);

  // Ctrl+Z / Ctrl+Shift+Z 快捷键（画布已处理 Ctrl+C/V，这里处理撤销/重做）。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (!mod || e.key.toLowerCase() !== "z") return;
      e.preventDefault();
      if (e.shiftKey) handleRedo();
      else handleUndo();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handleUndo, handleRedo]);

  const {
    currentSession,
    runState,
    graphProgress,
    isLoading,
    awaitingInput,
    fetchSessions,
    fetchNodeMetadata,
    loadSession,
    createSession,
    importSession,
    updateGraph,
    run,
    stop,
    publishSession,
    invokeSession,
    setCurrentSession,
    unsubscribe,
  } = useOrchestrationStore();
  const addToast = useToastStore((s) => s.addToast);

  useEffect(() => {
    void fetchSessions();
    void fetchNodeMetadata();
    return () => unsubscribe();
  }, [fetchSessions, fetchNodeMetadata, unsubscribe]);

  const isRunning = currentSession?.status === "running";

  // 结构同步：session（定义态）推送 / 加载 → 重建画布结构（合并运行态快照，保留用户布局）。
  useEffect(() => {
    if (!currentSession) return;
    setEnvVars(currentSession.graph.environment_variables ?? []);
    const runtimeSnapshot = useOrchestrationStore.getState().runState;
    setNodes((prev) =>
      currentSession.graph.nodes.map((n) => {
        const prevNode = prev.find((p) => p.id === n.id);
        return {
          id: n.id,
          type: n.node_type,
          position: prevNode?.position ?? n.position,
          parentNode: n.parent_id ?? undefined,
          extent: n.parent_id ? ("parent" as const) : undefined,
          style: n.node_type === "iteration" ? containerStyleOf(n.config) : undefined,
          data: {
            label: n.label,
            type: n.node_type,
            config: n.config,
            ...runtimeOf(runtimeSnapshot, n.id),
          } satisfies FlowNodeData,
        };
      }),
    );
    setEdges((prev) => {
      const next = currentSession.graph.edges.map((e) => {
        const prevEdge = prev.find((p) => p.id === e.id);
        const strokeColor =
          e.source_port === "__on_error__"
            ? "var(--color-error)"
            : e.is_back_edge
              ? "var(--color-warning)"
              : "var(--color-accent)";
        return {
          id: e.id,
          source: e.source,
          target: e.target,
          label: e.label ?? undefined,
          sourceHandle: e.source_port ?? undefined,
          targetHandle: e.target_port ?? undefined,
          isBackEdge: e.is_back_edge ?? undefined,
          type: "custom",
          animated: currentSession.status === "running" || (prevEdge?.animated ?? true),
          markerEnd: prevEdge?.markerEnd ?? { type: MarkerType.ArrowClosed, color: strokeColor },
          style: prevEdge?.style ?? {
            stroke: strokeColor,
            strokeWidth: 1.5,
            strokeDasharray: e.is_back_edge ? "5 3" : undefined,
          },
        } as Edge;
      });
      return next;
    });
  }, [currentSession, setNodes, setEdges]);

  // 运行态增量：runState 变化 → 按 node_id 打补丁节点运行字段（保留布局与编辑中的 config）。
  useEffect(() => {
    setNodes((prev) =>
      prev.map((n) => ({ ...n, data: { ...n.data, ...runtimeOf(runState, n.id) } })),
    );
  }, [runState, setNodes]);

  const handleSelect = useCallback(
    async (summary: SessionSummary) => {
      setSessionName(summary.name);
      setSelectedNodeId(null);
      setViewMode("editor");
      // 加载全量（store 内置 WS 订阅；加载后由 currentSession effect 同步画布）。
      await loadSession(summary.id);
    },
    [loadSession],
  );

  const handleCreate = useCallback(
    async (name?: string, description?: string) => {
      const session = await createSession(
        name?.trim() || `编排 ${new Date().toLocaleString()}`,
        description,
      );
      if (!session) {
        addToast("error", "创建失败", "请稍后重试。");
        return;
      }
      setSessionName(session.name);
      const flow = toFlow(session, null);
      setNodes(flow.nodes);
      setEdges(flow.edges);
      setSelectedNodeId(null);
      setViewMode("editor");
    },
    [createSession, setNodes, setEdges, addToast],
  );

  const handleBack = useCallback(() => {
    unsubscribe();
    setCurrentSession(null);
    setViewMode("list");
    void fetchSessions();
  }, [unsubscribe, setCurrentSession, fetchSessions]);

  /** 导出 DSL：拉取 YAML Blob 并以会话名命名下载（定义态，不含运行信息）。 */
  const handleExport = useCallback(async () => {
    if (!currentSession) return;
    try {
      const blob = await orchestrationApi.exportDsl(currentSession.id);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `${sessionName.trim() || currentSession.name}.yml`;
      a.click();
      URL.revokeObjectURL(url);
      addToast("success", "已导出", "DSL 文件（YAML）已下载。");
    } catch (e) {
      addToast("error", "导出失败", e instanceof Error ? e.message : String(e));
    }
  }, [currentSession, sessionName, addToast]);

  /** 导入 DSL：后端校验（kind/版本/图）后创建新编排并进入编辑器。 */
  const handleImport = useCallback(
    async (content: string) => {
      try {
        const session = await importSession(content);
        setSessionName(session.name);
        setSelectedNodeId(null);
        setViewMode("editor");
        addToast("success", "导入成功", `已创建编排「${session.name}」。`);
      } catch (e) {
        addToast("error", "导入失败", e instanceof Error ? e.message : String(e));
      }
    },
    [importSession, addToast],
  );

  const handleSave = useCallback(async () => {
    if (!currentSession) return;
    const name = sessionName.trim();
    if (!name) {
      addToast("error", "名称不能为空", "请输入流程编排名称。");
      return;
    }
    const updated = await updateGraph(
      currentSession.id,
      toGraph(nodes, edges, currentSession.graph.version, envVars),
    );
    if (!updated) return;
    if (updated.name !== name) {
      const { renameSession } = useOrchestrationStore.getState();
      const renamed = await renameSession(currentSession.id, name);
      if (!renamed) {
        addToast("error", "名称保存失败", "流程图已保存，但名称更新未生效，请重试。");
        return;
      }
    }
    addToast("success", "保存成功", "流程图已更新。");
  }, [currentSession, sessionName, nodes, edges, envVars, updateGraph, addToast]);

  /** 环境变量确认：更新草稿并立即随图保存（不经画布，节点/边保持原样）。 */
  const handleEnvConfirm = useCallback(
    async (next: EnvVar[]) => {
      setEnvOpen(false);
      if (!currentSession) return;
      setEnvVars(next);
      const updated = await updateGraph(
        currentSession.id,
        toGraph(nodes, edges, currentSession.graph.version, next),
      );
      if (updated) addToast("success", "环境变量已保存", "全节点可经 {{#env.名称#}} 引用。");
    },
    [currentSession, nodes, edges, updateGraph, addToast],
  );

  /** Start 节点声明的输入变量（运行时经弹窗收集；无声明直接运行）。 */
  const startVariables = useMemo(() => {
    const startNode = nodes.find((n) => n.type === "start");
    const config = (startNode?.data as FlowNodeData | undefined)?.config;
    return ((config?.variables as StartVariableDef[] | undefined) ?? []).filter((v) =>
      v.name.trim(),
    );
  }, [nodes]);

  /** 保存后全量重跑（inputs 为 Start 变量运行入参，无声明时不传）。 */
  const doRun = useCallback(
    async (inputs?: RunInputs) => {
      await handleSave();
      const session = useOrchestrationStore.getState().currentSession;
      if (session) {
        // 执行按钮 = 全量重跑（对齐 Dify 编辑器「运行」：每次从头执行，不复用
        // 上一 run 的节点缓存）；增量模式仅用于节点「跑到此处」。
        await run(session.id, true, inputs);
        addToast("success", "已启动", "编排执行已启动，进度将实时推送。");
      }
    },
    [run, handleSave, addToast],
  );

  const handleRun = useCallback(async () => {
    if (!currentSession) {
      addToast("warning", "请先保存", "运行前需要先保存当前流程。");
      return;
    }
    const hasStart = nodes.some((n) => n.type === "start");
    const hasEnd = nodes.some((n) => n.type === "end");
    if (!hasStart || !hasEnd) {
      addToast("error", "图不完整", "运行前请确保包含开始与结束节点。");
      return;
    }
    // Start 声明了输入变量 → 先弹窗收集运行入参（对齐 Dify 运行表单）。
    if (startVariables.length > 0) {
      setInputsOpen(true);
      return;
    }
    await doRun();
  }, [currentSession, nodes, startVariables, doRun, addToast]);

  const handleStop = useCallback(async () => {
    if (!currentSession) return;
    await stop(currentSession.id);
    addToast("info", "已请求停止", "执行将在当前节点完成后中断。");
  }, [currentSession, stop, addToast]);

  /** 发布：先保存草稿，再将当前图发布为不可变版本（对齐 Dify 发布语义）。 */
  const handlePublish = useCallback(async () => {
    if (!currentSession || isRunning) return;
    setPublishing(true);
    try {
      await handleSave();
      const info = await publishSession(currentSession.id);
      if (info) {
        // 自动识别入参：发布时从输入类节点（text_input/file/image）提取的参数。
        const autoCount = info.input_schema.filter((v) => v.target).length;
        addToast(
          "success",
          `已发布 v${info.version}`,
          autoCount > 0
            ? `自动识别输入节点入参 ${autoCount} 个；调用将运行此发布版本，修改草稿后需再次发布生效。`
            : "调用将运行此发布版本；修改草稿后需再次发布生效。",
        );
      } else {
        addToast("error", "发布失败", "请检查流程图后重试。");
      }
    } finally {
      setPublishing(false);
    }
  }, [currentSession, isRunning, handleSave, publishSession, addToast]);

  /** 发布时的输入模式（调用面板按此渲染表单）。 */
  const publishVariables = useMemo(
    () => currentSession?.publish?.input_schema ?? [],
    [currentSession],
  );

  /** blocking 调用发布快照（进度经 WS 实时推送，终态返回后提示）。 */
  const doInvoke = useCallback(
    async (inputs?: RunInputs) => {
      if (!currentSession?.publish) return;
      setInvoking(true);
      try {
        const run = await invokeSession(currentSession.id, inputs);
        if (!run) {
          addToast("error", "调用失败", "请确认编排已发布且未在执行中。");
        } else if (run.status === "completed" || run.status === "partial_succeeded") {
          addToast("success", `调用完成（v${currentSession.publish.version}）`, "已运行发布版本。");
        } else {
          addToast("warning", "调用未成功", `运行终态：${run.status}。`);
        }
      } finally {
        setInvoking(false);
      }
    },
    [currentSession, invokeSession, addToast],
  );

  /** 调用入口：有输入声明先弹窗收集，无声明直接调用（blocking 等待终态）。 */
  const handleInvoke = useCallback(() => {
    if (!currentSession?.publish || invoking) return;
    if (publishVariables.length > 0) {
      setInvokeOpen(true);
      return;
    }
    void doInvoke();
  }, [currentSession, publishVariables, invoking, doInvoke]);

  const handleNodeSelect = useCallback((node: Node | null) => {
    setSelectedNodeId(node?.id ?? null);
  }, []);

  const handleNodeUpdate = useCallback(
    (id: string, patch: Partial<FlowNodeData>) => {
      setNodes((nds) =>
        nds.map((n) => (n.id === id ? { ...n, data: { ...n.data, ...patch } } : n)),
      );
    },
    [setNodes],
  );

  const selectedNode = useMemo(
    () => nodes.find((n) => n.id === selectedNodeId) ?? null,
    [nodes, selectedNodeId],
  );

  if (viewMode === "list") {
    return <SessionList onSelect={handleSelect} onCreate={handleCreate} onImport={handleImport} />;
  }

  const progress = graphProgress;
  const progressPct =
    progress && progress.totalNodes > 0
      ? Math.round(((progress.completedNodes + progress.failedNodes) / progress.totalNodes) * 100)
      : 0;
  const runDur = runState ? runDurationMs(runState) : null;

  return (
    <div className="relative flex h-full flex-col overflow-hidden bg-[var(--color-bg-settings)]">
      {/* 加载遮罩：遮罩单独淡入淡出，内容套 Modal 同款收拢动效（评审报告 5.2） */}
      <AnimatePresence>
        {isLoading && (
          <div
            key="loading-mask"
            className="absolute inset-0 z-[var(--z-dropdown)] flex items-center justify-center"
          >
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.15 }}
              className="absolute inset-0 bg-[var(--color-bg-settings)]/60"
            />
            <motion.div
              initial={{ opacity: 0, scale: 0.96, y: 16 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.96, y: 16 }}
              transition={{ duration: 0.2, ease: EASE_OUT }}
              className="relative flex items-center justify-center"
            >
              <Loader2 size={22} className="animate-spin text-[var(--color-accent)]" />
            </motion.div>
          </div>
        )}
      </AnimatePresence>

      {/* 顶部工具栏 */}
      <header className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-3">
        <div className="flex items-center gap-2">
          {onToggleSidebar && (
            <Tooltip content={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"} side="bottom">
              <button
                onClick={onToggleSidebar}
                aria-label={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"}
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                {isSidebarCollapsed ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
              </button>
            </Tooltip>
          )}
          <Tooltip content="返回列表" side="bottom">
            <button
              onClick={handleBack}
              aria-label="返回列表"
              className="inline-flex items-center gap-1 rounded-md px-2 py-1.5 text-13 font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <ChevronLeft size={15} />
              返回列表
            </button>
          </Tooltip>
          <div className="flex flex-col">
            <input
              value={sessionName}
              onChange={(e) => setSessionName(e.target.value)}
              className="w-56 rounded border-none bg-transparent px-1 text-13 font-semibold text-[var(--color-text-primary)] outline-none transition-colors focus:bg-[var(--color-bg-hover)]"
            />
            <span className="px-1 text-11 text-[var(--color-text-tertiary)]">
              {currentSession ? `ID: ${currentSession.id.slice(0, 8)}` : "未保存草稿"}
            </span>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {/* 发布版本徽标（已发布时展示，仅背景色克制表达） */}
          {currentSession?.publish && (
            <Tooltip
              content={`已发布 v${currentSession.publish.version} · ${currentSession.publish.published_at}`}
              variant="multiline"
            >
              <span
                className="rounded bg-[var(--color-accent-subtle)] px-2 py-0.5 text-11 font-semibold text-[var(--color-accent)]"
              >
                已发布 v{currentSession.publish.version}
              </span>
            </Tooltip>
          )}
          {/* 运行历史抽屉入口 */}
          <Tooltip content="运行历史与回放">
            <button
              onClick={() => setHistoryOpen(true)}
              disabled={!currentSession}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              <History size={13} />
              历史
            </button>
          </Tooltip>
          {/* 图级环境变量入口（{{#env.x#}} 命名空间，对齐 Dify） */}
          <Tooltip content="图级环境变量（{{#env.名称#}} 引用）">
            <button
              onClick={() => setEnvOpen(true)}
              disabled={!currentSession}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              <Variable size={13} />
              环境
            </button>
          </Tooltip>
          {/* 导出 DSL：YAML 文件下载（定义态，可跨实例导入） */}
          <Tooltip content="导出 DSL 文件（YAML）">
            <button
              onClick={() => void handleExport()}
              disabled={!currentSession}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              <Download size={13} />
              导出
            </button>
          </Tooltip>
          {/* run 摘要：墙钟时长 + token 用量 */}
          {runState && (
            <Tooltip content={`运行 ${runState.run_id.slice(0, 8)}`}>
              <div
                className="flex items-center gap-1.5 rounded-full bg-[var(--color-bg-hover)] px-2 py-0.5 text-11 font-semibold text-[var(--color-text-tertiary)]"
              >
                {runDur !== null && <span>{fmtDuration(runDur)}</span>}
                <span>{runState.usage.total_tokens} tokens</span>
              </div>
            </Tooltip>
          )}
          {/* 进度条 */}
          {progress && progress.phase !== "end" && isRunning && (
            <div className="flex items-center gap-2">
              <div className="h-1.5 w-32 overflow-hidden rounded-full bg-[var(--color-bg-hover)]">
                <div
                  className="h-full rounded-full bg-[var(--color-accent)] transition-all"
                  style={{ width: `${progressPct}%` }}
                />
              </div>
              <span className="text-11 font-semibold text-[var(--color-text-tertiary)]">
                {progress.completedNodes + progress.failedNodes}/{progress.totalNodes}
              </span>
            </div>
          )}
          {progress?.phase === "end" && (
            <span
              className={`rounded-full px-2 py-0.5 text-11 font-semibold ${
                progress.status === "completed"
                  ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                  : "bg-[var(--color-error-subtle)] text-[var(--color-error)]"
              }`}
            >
              {progress.status === "completed" ? "执行完成" : "执行失败"}
            </span>
          )}

          <Tooltip content="保存编排">
            <button
              onClick={handleSave}
              disabled={isRunning || !currentSession}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              <Save size={13} />
              保存
            </button>
          </Tooltip>

          {/* 发布：保存草稿并发布为不可变版本（invoke 一律运行发布快照） */}
          <Tooltip content={currentSession?.publish ? "发布新版本（覆盖当前发布版本）" : "发布当前草稿"}>
            <button
              onClick={handlePublish}
              disabled={isRunning || !currentSession || publishing}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              {publishing ? <Loader2 size={13} className="animate-spin" /> : <Rocket size={13} />}
              发布
            </button>
          </Tooltip>

          {/* 调用：blocking 运行发布快照（未发布时禁用） */}
          {currentSession?.publish && (
            <Tooltip content="调用已发布版本（blocking 等待终态）">
              <button
                onClick={handleInvoke}
                disabled={isRunning || invoking}
                className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
              >
                {invoking ? <Loader2 size={13} className="animate-spin" /> : <Zap size={13} />}
                调用
              </button>
            </Tooltip>
          )}

          {/* 撤销/重做 */}
          <div className="flex items-center overflow-hidden rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)]">
            <Tooltip content="撤销 (Ctrl+Z)">
              <button
                onClick={handleUndo}
                disabled={!canUndo || isRunning}
                aria-label="撤销"
                className="flex h-7 w-7 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
              >
                <Undo2 size={13} />
              </button>
            </Tooltip>
            <div className="h-4 w-px bg-[var(--color-border-subtle)]" />
            <Tooltip content="重做 (Ctrl+Shift+Z)">
              <button
                onClick={handleRedo}
                disabled={!canRedo || isRunning}
                aria-label="重做"
                className="flex h-7 w-7 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
              >
                <Redo2 size={13} />
              </button>
            </Tooltip>
          </div>

          {isRunning ? (
            <button
              onClick={handleStop}
              className="flex items-center gap-1.5 rounded-md bg-[var(--color-error)] px-3.5 py-1.5 text-12 font-semibold text-white transition-colors hover:bg-[var(--color-error-hover)]"
            >
              <Square size={12} fill="currentColor" />
              停止
            </button>
          ) : (
            <button
              onClick={handleRun}
              className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3.5 py-1.5 text-12 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <Play size={12} fill="currentColor" />
              执行
            </button>
          )}
        </div>
      </header>

      {/* 画布 + 属性面板 */}
      <div className="flex min-h-0 flex-1">
        <div className="relative min-w-0 flex-1">
          <FlowCanvas
            nodes={nodes}
            edges={edges}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            setNodes={setNodes}
            setEdges={setEdges}
            onNodeSelect={handleNodeSelect}
            selectedNodeId={selectedNodeId}
            activeNodeId={progress?.currentNodeId ?? null}
            focusRequest={focusRequest}
            isRunning={isRunning}
          />
          {/* HITL 待填表单（human_input 节点暂停时内联停靠画布底部） */}
          {awaitingInput && (
            <AwaitingInputCard
              key={`${awaitingInput.runId}:${awaitingInput.nodeId}`}
              nodeLabel={
                (nodes.find((n) => n.id === awaitingInput.nodeId)?.data as
                  | FlowNodeData
                  | undefined)?.label ?? awaitingInput.nodeId
              }
            />
          )}
        </div>
        {selectedNode && (
          <PropertyPanel
            node={selectedNode}
            onClose={() => setSelectedNodeId(null)}
            onUpdate={handleNodeUpdate}
            nodes={nodes}
            onJumpToNode={(id) => setFocusRequest({ nodeId: id, seq: Date.now() })}
          />
        )}
      </div>

      {/* 运行历史 + journal 回放抽屉 */}
      {currentSession && (
        <RunHistoryDrawer
          open={historyOpen}
          onClose={() => setHistoryOpen(false)}
          sessionId={currentSession.id}
        />
      )}

      {/* 版本历史抽屉（发布快照列表 / 查看 / 回滚） */}
      {currentSession && (
        <VersionHistoryDrawer
          open={versionsOpen}
          onClose={() => setVersionsOpen(false)}
          sessionId={currentSession.id}
        />
      )}

      {/* 运行入参收集（Start 节点声明输入变量时） */}
      <RunInputsDialog
        open={inputsOpen}
        variables={startVariables}
        onClose={() => setInputsOpen(false)}
        onConfirm={(inputs) => {
          setInputsOpen(false);
          void doRun(inputs);
        }}
      />

      {/* 调用入参收集（按发布时 input_schema；blocking 运行发布快照） */}
      <RunInputsDialog
        open={invokeOpen}
        variables={publishVariables}
        onClose={() => setInvokeOpen(false)}
        onConfirm={(inputs) => {
          setInvokeOpen(false);
          void doInvoke(inputs);
        }}
      />

      {/* 图级环境变量编辑（确认即随图保存） */}
      <EnvVarsDialog
        open={envOpen}
        vars={envVars}
        onClose={() => setEnvOpen(false)}
        onConfirm={(next) => void handleEnvConfirm(next)}
      />
    </div>
  );
}
