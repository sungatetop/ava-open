// 工作流类型契约（镜像 ava-server::workflow::state 与 ava_workflow::event/model，
// 字段一一对应，无需映射；与 orchestration 类型完全独立）。

/** 阶段预声明（仅供 UI 预展示，镜像 ava_workflow::PhaseDecl）。 */
export interface WorkflowPhaseDecl {
  title: string;
  detail?: string;
}

/** run 运行态状态（引擎终态 + 运行中）。 */
export type WorkflowRunStatus = "running" | "completed" | "failed" | "killed";

/** 单个 agent 调用的运行态视图（镜像 ava_server::workflow::state::AgentStateView）。 */
export interface WorkflowAgentView {
  seq: number;
  label?: string;
  phase?: string;
  /** running / ok / skipped / dead */
  status: "running" | "ok" | "skipped" | "dead";
  token_count: number;
  tool_count: number;
  last_tool?: string;
  detail?: string;
}

/** 工作流 run 运行态（事件归约产物，镜像 ava_server::workflow::state::RunState）。 */
export interface WorkflowRunState {
  run_id: string;
  name: string;
  /** 归属工作空间（canonical 路径文本）。 */
  workspace: string;
  status: WorkflowRunStatus;
  description?: string;
  declared_phases: WorkflowPhaseDecl[];
  current_phase?: string;
  phases_done: string[];
  agents: WorkflowAgentView[];
  /** 最近日志（Log 事件，上限 50 条）。 */
  logs: string[];
  return_value?: unknown;
  error?: string;
  started_at: string;
  updated_at: string;
}

/** agent 调用结果三态（镜像 ava_workflow::AgentRunResult，kind 判别）。 */
export type WorkflowAgentResult =
  | {
      kind: "ok";
      output: unknown;
      output_tokens: number;
      token_count: number;
      tool_count: number;
      model?: string;
    }
  | { kind: "skipped" }
  | { kind: "dead"; reason: WorkflowDeadReason; detail?: string };

/** 失败原因分类（镜像 ava_workflow::DeadReason）。 */
export type WorkflowDeadReason =
  | "no_structured_output"
  | "invalid_structured_output"
  | "runner_threw"
  | "worktree_failed"
  | "unknown";

/** 工作流进度事件（镜像 ava_workflow::WorkflowEvent，type 判别）。 */
export type WorkflowEvent =
  | {
      type: "run_started";
      run_id: string;
      name: string;
      description?: string;
      declared_phases: WorkflowPhaseDecl[];
    }
  | { type: "phase_started"; run_id: string; phase: string }
  | { type: "phase_done"; run_id: string; phase: string }
  | {
      type: "agent_started";
      run_id: string;
      seq: number;
      label?: string;
      phase?: string;
    }
  | {
      type: "agent_progress";
      run_id: string;
      seq: number;
      token_count: number;
      tool_count: number;
      last_tool?: string;
    }
  | {
      type: "agent_done";
      run_id: string;
      seq: number;
      label?: string;
      phase?: string;
      result: WorkflowAgentResult;
    }
  | { type: "log"; run_id: string; message: string }
  | {
      type: "run_done";
      run_id: string;
      status: "completed" | "failed" | "killed";
      return_value?: unknown;
      error?: string;
    };

/** WS 推送消息（镜像 ava_server::workflow::WorkflowWsMessage，kind 判别）。 */
export type WorkflowWsMessage =
  | { kind: "state"; state: WorkflowRunState }
  | { kind: "event"; event: WorkflowEvent };

/** 命名工作流摘要（`<workspace>/.ava/workflows/<name>.json`）。 */
export interface NamedWorkflow {
  name: string;
  description?: string;
  path: string;
}

/** 启动入参：内联程序或命名工作流，可选参数与断点来源。 */
export interface WorkflowLaunchInput {
  program?: Record<string, unknown>;
  named?: string;
  args?: Record<string, unknown>;
  resume_from?: string;
}
