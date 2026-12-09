// 智能体编排 store：会话列表 / 当前会话 / 运行态 / 节点元数据缓存 / 图级进度 / WS 订阅。
// 三态分离（对齐后端）：session = 定义态；runState = 运行态（全量同步 + node_id 增量打补丁）。
// WS 事件（session / run_state / node_status / node_result / progress / node_delta /
// node_tool_call / human_input_requested）由本 store 统一消费；Agent 流式增量经
// nodeStreams 缓冲（合并刷新降频）。

import { create } from "zustand";
import { orchestrationApi } from "../api/orchestration";
import { connectOrchestrationEvents, type EventConnection } from "../events";
import type {
  AwaitingInputState,
  GraphProgress,
  NodeStreamState,
  NodeTypeMetadataEntry,
  OrchestrationNodeStatus,
  OrchestrationSession,
  PublishInfo,
  RunInputs,
  RunState,
  RunSummary,
  SessionSummary,
} from "../types/orchestration";

interface OrchestrationState {
  /** 会话摘要列表。 */
  sessions: SessionSummary[];
  /** 当前编辑中的会话（**定义态**：图结构 + 会话级状态，不含节点运行信息）。 */
  currentSession: OrchestrationSession | null;
  /** 当前运行态（最近 run 的全量同步 + 增量打补丁；null = 无运行历史）。 */
  runState: RunState | null;
  /** 运行摘要列表（倒序，runs REST 拉取）。 */
  runs: RunSummary[];
  /** 节点类型元数据缓存（后端权威源，一次拉取）。 */
  nodeMetadata: Record<string, NodeTypeMetadataEntry>;
  /** 图级执行进度（WS progress 事件维护）。 */
  graphProgress: GraphProgress | null;
  /** Agent 节点流式预览缓冲（node_delta/node_tool_call 实时累积，key = node_id）。 */
  nodeStreams: Record<string, NodeStreamState>;
  /** HITL 暂停待填表单（WS human_input_requested 维护；提交成功/新 run 清除）。 */
  awaitingInput: AwaitingInputState | null;
  isLoading: boolean;
  error: string | null;

  // Actions
  fetchSessions: () => Promise<void>;
  fetchNodeMetadata: () => Promise<void>;
  fetchRuns: (id: string) => Promise<void>;
  loadSession: (id: string) => Promise<void>;
  createSession: (name?: string, description?: string) => Promise<OrchestrationSession | null>;
  /** 导入 DSL 文本创建新编排（校验失败抛出后端文案，由调用方提示）。 */
  importSession: (content: string, name?: string) => Promise<OrchestrationSession>;
  /** 重命名编排会话；返回是否成功（失败已写入 error，由调用方提示）。 */
  renameSession: (id: string, name: string) => Promise<boolean>;
  deleteSession: (id: string) => Promise<void>;
  updateGraph: (
    id: string,
    graph: OrchestrationSession["graph"],
  ) => Promise<OrchestrationSession | null>;
  run: (id: string, forceRerun?: boolean, inputs?: RunInputs) => Promise<void>;
  runToNode: (id: string, nodeId: string) => Promise<void>;
  stop: (id: string) => Promise<void>;
  /** 发布当前草稿图为不可变版本（成功后同步 currentSession.publish 并刷新列表）。 */
  publishSession: (id: string, note?: string) => Promise<PublishInfo | null>;
  /** 调用已发布编排（blocking：运行发布快照图，等待终态返回 RunState）。 */
  invokeSession: (id: string, inputs?: RunInputs) => Promise<RunState | null>;
  clearNodeChat: (id: string, nodeId: string) => Promise<void>;
  setCurrentSession: (session: OrchestrationSession | null) => void;
  /** WS 推送的就地更新（不触发列表刷新）。 */
  applyWsSession: (session: OrchestrationSession) => void;
  /** 运行态全量同步（连接建立 / run 起止）。 */
  applyRunState: (run: RunState) => void;
  /** 节点状态增量打补丁（node_id 定位，不重建整图状态）。 */
  applyNodeStatus: (nodeId: string, status: OrchestrationNodeStatus, error?: string | null) => void;
  /** 节点输出增量打补丁。 */
  applyNodeResult: (nodeId: string, result: unknown) => void;
  /** Agent 节点流式文本增量（缓冲合并后落 nodeStreams）。 */
  applyNodeDelta: (nodeId: string, seq: number, delta: string) => void;
  /** Agent 节点工具调用事件（低频，直接落 nodeStreams）。 */
  applyNodeToolCall: (nodeId: string, ts: string, tool: string, phase: string, status?: string | null) => void;
  /** 清空流式缓冲（新 run 开始 / 会话切换）。 */
  clearNodeStreams: () => void;
  /** 提交 HITL 表单并续跑；失败抛出后端校验文案（调用方展示）。 */
  submitHumanInput: (id: string, values: Record<string, unknown>) => Promise<void>;
  subscribe: (id: string) => void;
  unsubscribe: () => void;
}

/** 流式 delta 合并刷新窗口（ms）：高频 token 增量按批提交，避免每条触发整树重渲染。 */
const STREAM_FLUSH_MS = 100;

/** 单节点流式缓冲中工具轨迹的最大保留条数（仅用于实时预览，回放走 journal）。 */
const MAX_TOOL_TRACES = 20;

/** 当前 WS 连接句柄（模块级，随 currentSession 切换）。 */
let wsConn: EventConnection | null = null;

export const useOrchestrationStore = create<OrchestrationState>((set, get) => {
  // 流式 delta 缓冲（模块级闭包：跨 applyNodeDelta 调用累积，定时统一落 store）。
  const deltaBuf = new Map<string, { text: string; seq: number }>();
  let flushTimer: number | null = null;

  const flushDeltas = () => {
    flushTimer = null;
    if (deltaBuf.size === 0) return;
    const prev = get().nodeStreams;
    const next: Record<string, NodeStreamState> = { ...prev };
    deltaBuf.forEach((buf, nodeId) => {
      const cur = next[nodeId];
      next[nodeId] = {
        text: (cur?.text ?? "") + buf.text,
        seq: Math.max(cur?.seq ?? 0, buf.seq),
        tools: cur?.tools ?? [],
      };
    });
    deltaBuf.clear();
    set({ nodeStreams: next });
  };

  const scheduleFlush = () => {
    if (flushTimer !== null) return;
    flushTimer = window.setTimeout(flushDeltas, STREAM_FLUSH_MS);
  };

  /** 清空缓冲与定时器（防新 run / 切会话后残留旧 delta 迟到落盘）。 */
  const resetStreamBuf = () => {
    deltaBuf.clear();
    if (flushTimer !== null) {
      window.clearTimeout(flushTimer);
      flushTimer = null;
    }
  };

  /** 会话处于 awaiting_input 时从最近 run 的 journal 恢复待填表单（刷新/重进恢复）。 */
  const restoreAwaitingInput = async (id: string, session: OrchestrationSession) => {
    if (session.status !== "awaiting_input") return;
    try {
      const runs = await orchestrationApi.listRuns(id);
      const latest = runs?.[0];
      if (!latest) return;
      const detail = await orchestrationApi.getRun(id, latest.run_id);
      const ev = [...(detail.journal ?? [])]
        .reverse()
        .find((e) => e.type === "human_input_requested");
      if (
        ev &&
        ev.type === "human_input_requested" &&
        detail.state.node_status[ev.node_id] === "awaiting_input"
      ) {
        set({
          awaitingInput: {
            runId: latest.run_id,
            nodeId: ev.node_id,
            prompt: ev.prompt,
            fields: ev.fields,
          },
        });
      }
    } catch (err) {
      console.error("[orchestration] 恢复待填表单失败:", err);
    }
  };

  return {
  sessions: [],
  currentSession: null,
  runState: null,
  runs: [],
  nodeMetadata: {},
  graphProgress: null,
  nodeStreams: {},
  awaitingInput: null,
  isLoading: false,
  error: null,

  fetchSessions: async () => {
    set({ isLoading: true, error: null });
    try {
      const sessions = await orchestrationApi.list();
      set({ sessions: sessions ?? [], isLoading: false });
    } catch (err) {
      set({ error: String(err), isLoading: false });
    }
  },

  fetchNodeMetadata: async () => {
    if (Object.keys(get().nodeMetadata).length > 0) return;
    try {
      const metadata = await orchestrationApi.nodeMetadata();
      set({ nodeMetadata: metadata ?? {} });
    } catch (err) {
      console.error("[orchestration] 拉取节点元数据失败:", err);
    }
  },

  fetchRuns: async (id) => {
    try {
      const runs = await orchestrationApi.listRuns(id);
      set({ runs: runs ?? [] });
    } catch (err) {
      console.error("[orchestration] 拉取运行历史失败:", err);
    }
  },

  loadSession: async (id) => {
    set({ isLoading: true, error: null });
    try {
      const session = await orchestrationApi.get(id);
      // 运行态清零，等 WS 连接建立后由 run_state 全量同步回填（避免跨会话串状态）。
      resetStreamBuf();
      set({
        currentSession: session,
        runState: null,
        graphProgress: null,
        nodeStreams: {},
        awaitingInput: null,
        isLoading: false,
      });
      get().subscribe(id);
      void get().fetchRuns(id);
      // 会话暂停在人工输入 → 从最近 run journal 恢复待填表单。
      void restoreAwaitingInput(id, session);
    } catch (err) {
      set({ error: String(err), isLoading: false });
    }
  },

  createSession: async (name, description) => {
    set({ isLoading: true, error: null });
    try {
      const session = await orchestrationApi.create(name, description);
      resetStreamBuf();
      set({
        currentSession: session,
        runState: null,
        runs: [],
        graphProgress: null,
        nodeStreams: {},
        awaitingInput: null,
        isLoading: false,
      });
      await get().fetchSessions();
      get().subscribe(session.id);
      return session;
    } catch (err) {
      set({ error: String(err), isLoading: false });
      return null;
    }
  },

  importSession: async (content, name) => {
    // 校验失败（kind/版本/图）直接抛后端 400 文案，由调用方 toast 展示。
    const session = await orchestrationApi.importDsl(content, name);
    resetStreamBuf();
    set({
      currentSession: session,
      runState: null,
      runs: [],
      graphProgress: null,
      nodeStreams: {},
      awaitingInput: null,
    });
    await get().fetchSessions();
    get().subscribe(session.id);
    return session;
  },

  renameSession: async (id, name) => {
    try {
      await orchestrationApi.rename(id, name);
      await get().fetchSessions();
      if (get().currentSession?.id === id) {
        const session = await orchestrationApi.get(id);
        set({ currentSession: session });
      }
      return true;
    } catch (err) {
      set({ error: String(err) });
      return false;
    }
  },

  deleteSession: async (id) => {
    try {
      await orchestrationApi.remove(id);
      if (get().currentSession?.id === id) {
        get().unsubscribe();
        resetStreamBuf();
        set({ currentSession: null, runState: null, runs: [], graphProgress: null, nodeStreams: {}, awaitingInput: null });
      }
      await get().fetchSessions();
    } catch (err) {
      set({ error: String(err) });
    }
  },

  updateGraph: async (id, graph) => {
    try {
      const session = await orchestrationApi.updateGraph(id, graph);
      // 保存只更新**定义态**；运行态不动（保存不写运行状态，对齐三态分离）。
      set({ currentSession: session });
      await get().fetchSessions();
      return session;
    } catch (err) {
      set({ error: String(err) });
      return null;
    }
  },

  run: async (id, forceRerun = false, inputs) => {
    try {
      await orchestrationApi.run(id, forceRerun, inputs);
    } catch (err) {
      set({ error: String(err) });
    }
  },

  runToNode: async (id, nodeId) => {
    try {
      await orchestrationApi.runToNode(id, nodeId);
    } catch (err) {
      set({ error: String(err) });
    }
  },

  stop: async (id) => {
    try {
      await orchestrationApi.stop(id);
    } catch (err) {
      set({ error: String(err) });
    }
  },

  publishSession: async (id, note) => {
    try {
      const info = await orchestrationApi.publish(id, note);
      if (get().currentSession?.id === id) {
        set({ currentSession: { ...get().currentSession!, publish: info } });
      }
      await get().fetchSessions();
      return info;
    } catch (err) {
      set({ error: String(err) });
      return null;
    }
  },

  invokeSession: async (id, inputs) => {
    try {
      const run = await orchestrationApi.invoke(id, inputs);
      return run ?? null;
    } catch (err) {
      set({ error: String(err) });
      return null;
    }
  },

  clearNodeChat: async (id, nodeId) => {
    try {
      await orchestrationApi.clearNodeChat(id, nodeId);
    } catch (err) {
      set({ error: String(err) });
    }
  },

  setCurrentSession: (session) => {
    get().unsubscribe();
    resetStreamBuf();
    set({
      currentSession: session,
      runState: null,
      runs: [],
      graphProgress: null,
      nodeStreams: {},
      awaitingInput: null,
    });
  },

  applyWsSession: (session) => {
    // 仅更新当前会话（其他会话推送忽略）；session 事件为定义态，运行态经 run_state/增量事件维护。
    if (get().currentSession?.id === session.id) {
      set({ currentSession: session });
    }
  },

  applyRunState: (run) => {
    if (!get().currentSession) return;
    const prev = get().runState;
    // 新 run（run_id 变化或首次同步）：清空上一轮流式缓冲，防残留串场。
    const newRun = !prev || prev.run_id !== run.run_id;
    if (newRun) resetStreamBuf();
    // run 离开 awaiting_input（新 run 启动 / 终态）→ 清除待填表单；暂停 run 的
    // 重连全量同步（status 仍 awaiting_input）保留已恢复的表单。
    const clearAwaiting = run.status !== "awaiting_input" && !!get().awaitingInput;
    set({
      runState: run,
      ...(newRun ? { nodeStreams: {} } : {}),
      ...(clearAwaiting ? { awaitingInput: null } : {}),
    });
  },

  applyNodeStatus: (nodeId, status, error) => {
    const prev = get().runState;
    if (!prev) return;
    const node_status = { ...prev.node_status, [nodeId]: status };
    const node_errors = { ...prev.node_errors };
    if (error) {
      node_errors[nodeId] = error;
    } else {
      delete node_errors[nodeId];
    }
    set({ runState: { ...prev, node_status, node_errors } });
  },

  applyNodeResult: (nodeId, result) => {
    const prev = get().runState;
    if (!prev) return;
    set({
      runState: {
        ...prev,
        node_outputs: { ...prev.node_outputs, [nodeId]: result },
      },
    });
  },

  applyNodeDelta: (nodeId, seq, delta) => {
    if (!get().currentSession) return;
    const buf = deltaBuf.get(nodeId);
    if (buf) {
      buf.text += delta;
      buf.seq = Math.max(buf.seq, seq);
    } else {
      deltaBuf.set(nodeId, { text: delta, seq });
    }
    scheduleFlush();
  },

  applyNodeToolCall: (nodeId, ts, tool, phase, status) => {
    if (!get().currentSession) return;
    const prev = get().nodeStreams;
    const cur = prev[nodeId];
    set({
      nodeStreams: {
        ...prev,
        [nodeId]: {
          text: cur?.text ?? "",
          seq: cur?.seq ?? 0,
          tools: [...(cur?.tools ?? []), { ts, tool, phase, status }].slice(-MAX_TOOL_TRACES),
        },
      },
    });
  },

  clearNodeStreams: () => {
    resetStreamBuf();
    set({ nodeStreams: {} });
  },

  submitHumanInput: async (id, values) => {
    const st = get().awaitingInput;
    if (!st) return;
    try {
      await orchestrationApi.submitHumanInput(id, st.runId, st.nodeId, values);
      // 提交成功即清除表单；续跑由新 run 的 run_state 全量同步驱动。
      set({ awaitingInput: null });
    } catch (err) {
      // 后端 400 携带校验文案（required/select），抛给表单卡片内联展示。
      throw err instanceof Error ? err : new Error(String(err));
    }
  },

  subscribe: (id) => {
    get().unsubscribe();
    wsConn = connectOrchestrationEvents(
      id,
      (event) => {
        if (event.kind === "session") {
          get().applyWsSession(event.session);
        } else if (event.kind === "run_state") {
          get().applyRunState(event.run);
        } else if (event.kind === "node_status") {
          get().applyNodeStatus(event.node_id, event.status, event.error);
        } else if (event.kind === "node_result") {
          get().applyNodeResult(event.node_id, event.result);
        } else if (event.kind === "progress") {
          set({ graphProgress: event.progress });
        } else if (event.kind === "node_delta") {
          get().applyNodeDelta(event.node_id, event.seq, event.delta);
        } else if (event.kind === "node_tool_call") {
          get().applyNodeToolCall(event.node_id, event.ts, event.tool, event.phase, event.status);
        } else if (event.kind === "human_input_requested") {
          set({
            awaitingInput: {
              runId: event.run_id,
              nodeId: event.node_id,
              prompt: event.prompt,
              fields: event.fields,
            },
          });
        }
      },
      (connected) => {
        if (!connected) set({ graphProgress: get().graphProgress });
      },
    );
  },

  unsubscribe: () => {
    wsConn?.close();
    wsConn = null;
  },
  };
});
