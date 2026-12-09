// 工作流 store：按 runId 维护运行态（WorkflowRunState），订阅 /ws/workflow/{runId}。
// 事件归约与后端 ava_server::workflow::state::apply_event 镜像（快照对齐 + 增量应用），
// 独立于 orchestrationStore（无互相引用）。

import { create } from "zustand";
import { workflowApi } from "../api/workflow";
import { connectWorkflowEvents, type EventConnection } from "../events";
import type {
  NamedWorkflow,
  WorkflowEvent,
  WorkflowLaunchInput,
  WorkflowRunState,
  WorkflowWsMessage,
} from "../types/workflow";

interface WorkflowState {
  /** 运行态表：runId → 运行态（WS 快照/事件归约维护）。 */
  runs: Record<string, WorkflowRunState>;
  /** 命名工作流（当前激活工作区 `.ava/workflows/*.json`）。 */
  named: NamedWorkflow[];
  isLoading: boolean;
  error: string | null;

  fetchRuns: () => Promise<void>;
  fetchNamed: () => Promise<void>;
  /** 启动 run（后台执行；调用方负责 subscribe(run_id)）。 */
  launch: (input: WorkflowLaunchInput) => Promise<WorkflowRunState | null>;
  killRun: (runId: string) => Promise<void>;
  /** 断点重放（journal 命中的调用不再 live 执行）。 */
  resumeRun: (
    runId: string,
    args?: Record<string, unknown>,
  ) => Promise<WorkflowRunState | null>;
  /** 订阅 run 事件流（连接建立先收全量快照）。 */
  subscribe: (runId: string) => void;
  unsubscribe: (runId: string) => void;
  /** WS 消息入口：kind = state 全量替换 / event 增量归约。 */
  applyWsMessage: (message: WorkflowWsMessage) => void;
}

/** 当前 WS 连接句柄表（模块级，runId → 连接）。 */
const connections = new Map<string, EventConnection>();

export const useWorkflowStore = create<WorkflowState>((set, get) => ({
  runs: {},
  named: [],
  isLoading: false,
  error: null,

  fetchRuns: async () => {
    set({ isLoading: true, error: null });
    try {
      const runs = await workflowApi.listRuns();
      set((state) => {
        const next = { ...state.runs };
        for (const run of runs ?? []) next[run.run_id] = run;
        return { runs: next, isLoading: false };
      });
    } catch (err) {
      set({ error: String(err), isLoading: false });
    }
  },

  fetchNamed: async () => {
    try {
      const named = await workflowApi.listNamed();
      set({ named: named ?? [] });
    } catch (err) {
      console.error("[workflow] 拉取命名工作流失败:", err);
    }
  },

  launch: async (input) => {
    set({ error: null });
    try {
      const run = await workflowApi.launch(input);
      if (run) {
        set((state) => ({ runs: { ...state.runs, [run.run_id]: run } }));
      }
      return run ?? null;
    } catch (err) {
      set({ error: String(err) });
      return null;
    }
  },

  killRun: async (runId) => {
    try {
      await workflowApi.killRun(runId);
    } catch (err) {
      set({ error: String(err) });
    }
  },

  resumeRun: async (runId, args) => {
    set({ error: null });
    try {
      const run = await workflowApi.resumeRun(runId, args);
      if (run) {
        set((state) => ({ runs: { ...state.runs, [run.run_id]: run } }));
      }
      return run ?? null;
    } catch (err) {
      set({ error: String(err) });
      return null;
    }
  },

  subscribe: (runId) => {
    if (connections.has(runId)) return;
    const conn = connectWorkflowEvents(runId, (message) => {
      get().applyWsMessage(message as WorkflowWsMessage);
    });
    connections.set(runId, conn);
    // 冷启动兜底：WS 快照前先拉一次详情（终态 run 可能无活跃连接推送）。
    workflowApi
      .getRun(runId)
      .then((run) => {
        if (run) {
          set((state) => ({ runs: { ...state.runs, [run.run_id]: run } }));
        }
      })
      .catch(() => undefined);
  },

  unsubscribe: (runId) => {
    connections.get(runId)?.close();
    connections.delete(runId);
  },

  applyWsMessage: (message) => {
    if (message?.kind === "state") {
      const run = message.state;
      set((state) => ({ runs: { ...state.runs, [run.run_id]: run } }));
      return;
    }
    if (message?.kind === "event") {
      const event = message.event;
      set((state) => {
        const current = state.runs[event.run_id];
        if (!current) return state;
        return {
          runs: { ...state.runs, [event.run_id]: applyEvent(current, event) },
        };
      });
    }
  },
}));

/** 日志环形上限（与后端 MAX_LOGS 一致）。 */
const MAX_LOGS = 50;

/** 事件归约（纯函数）：镜像 ava_server::workflow::state::apply_event。 */
export function applyEvent(
  state: WorkflowRunState,
  event: WorkflowEvent,
): WorkflowRunState {
  switch (event.type) {
    case "run_started":
      return {
        ...state,
        name: event.name,
        description: event.description,
        declared_phases: event.declared_phases,
        status: "running",
      };
    case "phase_started":
      return { ...state, current_phase: event.phase };
    case "phase_done": {
      const phases_done = state.phases_done.includes(event.phase)
        ? state.phases_done
        : [...state.phases_done, event.phase];
      return {
        ...state,
        phases_done,
        current_phase:
          state.current_phase === event.phase ? undefined : state.current_phase,
      };
    }
    case "agent_started":
      return {
        ...state,
        agents: [
          ...state.agents,
          {
            seq: event.seq,
            label: event.label,
            phase: event.phase,
            status: "running",
            token_count: 0,
            tool_count: 0,
          },
        ],
      };
    case "agent_progress": {
      const agents = [...state.agents];
      const index = findAgentIndex(agents, event.seq);
      if (index >= 0) {
        agents[index] = {
          ...agents[index],
          token_count: event.token_count,
          tool_count: event.tool_count,
          last_tool: event.last_tool ?? agents[index].last_tool,
        };
      }
      return { ...state, agents };
    }
    case "agent_done": {
      const result = event.result;
      const status =
        result.kind === "ok" ? "ok" : result.kind === "skipped" ? "skipped" : "dead";
      const detail =
        result.kind === "dead"
          ? result.detail
            ? `${result.reason}: ${result.detail}`
            : result.reason
          : undefined;
      const agents = [...state.agents];
      const index = findAgentIndex(agents, event.seq);
      if (index >= 0) {
        // 重放命中只发 AgentDone（无前置 AgentStarted），此处兜底建视图（对齐后端）。
        agents[index] = {
          ...agents[index],
          status,
          detail,
          label: event.label ?? agents[index].label,
          phase: event.phase ?? agents[index].phase,
        };
        return { ...state, agents };
      }
      return {
        ...state,
        agents: [
          ...agents,
          {
            seq: event.seq,
            label: event.label,
            phase: event.phase,
            status,
            token_count: 0,
            tool_count: 0,
            detail,
          },
        ],
      };
    }
    case "log": {
      const logs = [...state.logs, event.message];
      if (logs.length > MAX_LOGS) logs.splice(0, logs.length - MAX_LOGS);
      return { ...state, logs };
    }
    case "run_done":
      return {
        ...state,
        status: event.status,
        return_value: event.return_value,
        error: event.error,
        current_phase: undefined,
      };
  }
}

/** 从后往前找同 seq 的 agent 视图（对齐后端 iter_mut().rev()）。 */
function findAgentIndex(
  agents: WorkflowRunState["agents"],
  seq: number,
): number {
  for (let i = agents.length - 1; i >= 0; i -= 1) {
    if (agents[i].seq === seq) return i;
  }
  return -1;
}
