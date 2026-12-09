// 工作流 API —— 对接后端 /v1/workflow 端点（与 orchestration API 相互独立）。
// 后端 DTO 与前端类型契约一致（types/workflow.ts 镜像 ava-server::workflow），
// 仅允许经 client.ts 的 api 对象发请求（项目规范 6.3）。

import { api } from "./client";
import type {
  NamedWorkflow,
  WorkflowLaunchInput,
  WorkflowRunState,
} from "../types/workflow";

export const workflowApi = {
  /** run 列表（当前激活工作区，内存 + 磁盘水合）。 */
  listRuns: () => api.get<WorkflowRunState[]>("/v1/workflow/runs"),

  /** run 详情（内存优先，回退磁盘 state.json）。 */
  getRun: (runId: string) =>
    api.get<WorkflowRunState>(
      `/v1/workflow/runs/${encodeURIComponent(runId)}`,
    ),

  /** 启动工作流 run（后台执行，进度走 /ws/workflow/{runId}）。 */
  launch: (input: WorkflowLaunchInput) =>
    api.post<WorkflowRunState>("/v1/workflow/runs", input),

  /** 终止运行中的 run（取消传导到在跑子智能体）。 */
  killRun: (runId: string) =>
    api.post<{ ok: boolean }>(
      `/v1/workflow/runs/${encodeURIComponent(runId)}/kill`,
    ),

  /** 断点重放：journal 命中的调用不再 live 执行。 */
  resumeRun: (runId: string, args?: Record<string, unknown>) =>
    api.post<WorkflowRunState>(
      `/v1/workflow/runs/${encodeURIComponent(runId)}/resume`,
      args ? { args } : undefined,
    ),

  /** 列出 `<workspace>/.ava/workflows/*.json` 命名工作流。 */
  listNamed: () => api.get<NamedWorkflow[]>("/v1/workflow/named"),
};
