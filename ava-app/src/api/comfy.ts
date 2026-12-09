// ComfyUI 连接模块 API。
// 对接 ava-server 的 /v1/comfy/* 八端点（连接配置 / 工作流库 / 启用表 / 执行）。
// token 走 secretsApi 直写（key=comfy:api_token），与 search 分区一致，不进本模块。

import { api } from "./client";

/** GET/PUT /v1/comfy/connection 响应（PUT body 同形，token 字段可选）。 */
export interface ComfyConnection {
  enabled: boolean;
  base_url: string;
  has_token: boolean;
}

/** POST /v1/comfy/connection/test 响应（失败时 HTTP 非 2xx，err 经 catch 捕获）。 */
export interface ComfyTestResult {
  ok: boolean;
  version?: string;
  device?: string;
}

/** 参数目录条目（kind: image/video/audio/text/seed/int/float/bool/enum；min/max 仅 int/float 携带）。 */
export interface ComfyWorkflowParam {
  name: string;
  kind: string;
  node_id: string;
  field: string;
  default?: unknown;
  options?: string[];
  min?: number | null;
  max?: number | null;
}

/** GET /v1/comfy/workflows 条目。 */
export interface ComfyWorkflow {
  name: string;
  modality: string;
  has_prompt: boolean;
  image_input_count: number;
  has_video_input: boolean;
  has_audio_input: boolean;
  has_size: boolean;
  has_seed: boolean;
  enabled_as_tool: boolean;
  params: ComfyWorkflowParam[];
}

/** POST /v1/comfy/workflows/refresh 响应。 */
export interface ComfyRefreshResult {
  imported: string[];
  skipped: { name: string; reason: string }[];
  failed: { name: string; error: string }[];
  warnings: string[];
}

/** POST /v1/comfy/workflows/{name}/run 响应（P1 产物落本地 artifacts）。 */
export interface ComfyRunResult {
  prompt_id: string;
  outputs: { kind: string; path: string }[];
}

export const comfyApi = {
  /** 读取连接配置。 */
  getConnection: () => api.get<ComfyConnection>("/v1/comfy/connection"),

  /** 更新连接配置（enabled / base_url；token 走 secretsApi）。 */
  updateConnection: (patch: Partial<ComfyConnection>) =>
    api.put<ComfyConnection>("/v1/comfy/connection", patch),

  /** 探测实例（允许未启用时调用）。 */
  test: () => api.post<ComfyTestResult>("/v1/comfy/connection/test"),

  /** 工作流清单（含启用表与参数目录；未启用时 409）。 */
  listWorkflows: () => api.get<{ workflows: ComfyWorkflow[] }>("/v1/comfy/workflows"),

  /** 从实例重新导入工作流库（不动启用表）。 */
  refresh: () => api.post<ComfyRefreshResult>("/v1/comfy/workflows/refresh"),

  /** 更新工具启用表。 */
  setEnabledAsTool: (name: string, enabledAsTool: boolean) =>
    api.patch<{ name: string; enabled_as_tool: boolean }>(
      `/v1/comfy/workflows/${encodeURIComponent(name)}`,
      { enabled_as_tool: enabledAsTool },
    ),

  /** 删除本地工作流文件与启用表项。 */
  deleteWorkflow: (name: string) =>
    api.delete<{ deleted: string }>(`/v1/comfy/workflows/${encodeURIComponent(name)}`),

  /** 执行工作流（设置页「运行测试」；body 为 RunRequest 产品面同形）。 */
  run: (name: string, body: Record<string, unknown>) =>
    api.post<ComfyRunResult>(`/v1/comfy/workflows/${encodeURIComponent(name)}/run`, body),
};
