import { api } from "./client";
import type {
  ModelKind,
  CreativeTaskType,
  ModelPrice,
  ModelEntryDTO,
} from "../types/models";
import type { CreativeCanvasConfig } from "../types/creativeCanvas";
// 创作（Creative）模块 API。

// 为外部引用（api/index.ts、utils/nodeModelFilter.ts 等）保留这些类型的 creative.ts 再导出。
export type { ModelKind, CreativeTaskType, ModelPrice };

export interface CreativeProviderConfig {
  id: string;
  name: string;
  provider_type: string;
  base_url: string;
  api_key: string;
  enabled: boolean;
}

/** 统一模型条目（对齐 Rust ava_providers::models::ModelEntry）。
 *  与旧 AigcModel 的关键差异：以 task_abilities: CreativeTaskType[]（非互斥能力集合）
 *  承载任务能力，新增 kind/context_window/tokens/prices/raw 统一字段，旧 model_type
 *  不再回写后端。
 *  类型主体与 `models.ModelEntryDTO` 对齐，确保模型引擎与创作引擎同一数据契约。 */
export interface ModelEntry extends Omit<ModelEntryDTO, "task_abilities" | "prices"> {
  /** 该条目支持的创作任务能力集合（非互斥，可多个） */
  task_abilities: CreativeTaskType[];
  /** 供应商原始价格信息：可能多条（输入/输出/图像/视频等） */
  prices: ModelPrice[];
  // 字段重定义与 ModelEntryDTO 完全一致，仅为更严格的必填/必选语义。
  id: string;
  provider_id: string;
  model_id: string;
  name: string;
  kind: ModelKind;
  status?: string;
  description?: string;
  context_window?: number;
  input_tokens?: number;
  output_tokens?: number;
  raw?: unknown;
}

/** 兼容旧 API：对外仍导出 AigcModel = ModelEntry，便于存量代码增量迁移。
 *  注意：不再存在 `.model_type` 字段，请改用 `.task_abilities`。 */
export type AigcModel = ModelEntry;

export interface CreativeTask {
  id: string;
  provider: string;
  model: string;
  task_type: string;
  status:
    | { status: "pending" }
    | { status: "running" }
    | { status: "completed" }
    | { status: "failed"; failed: string };
  progress: number;
  result_url?: string;
  result_text?: string;
  local_path?: string;
  prompt: string;
}

/** 任务类型 → 默认供应商/模型 映射 */
export type CreativeDefaults = Record<string, { provider: string; model: string }>;

/** 画布记录（后端 user.db 持久化） */
export interface CreativeCanvasRecord {
  id: string;
  name: string;
  data: CreativeCanvasConfig;
  created_at: string;
  updated_at: string;
}

export const creativeApi = {
  // 创作供应商只读列表（供应商配置/密钥由统一模型引擎管理，见 ModelManager）。
  listProviders: () => api.get<{ providers: CreativeProviderConfig[] }>("/v1/creative/providers"),
  syncModels: (providerId: string) =>
    api.post<{ models: ModelEntry[] }>("/v1/creative/models/sync", { provider: providerId }),
  listModels: (providerId: string) =>
    api.get<{ models: ModelEntry[] }>(`/v1/creative/models?provider=${encodeURIComponent(providerId)}`),
  submitTask: (provider: string, taskType: string, params: Record<string, unknown>) =>
    api.post<{ task_id: string }>("/v1/creative/tasks", { provider, task_type: taskType, params }),
  getTask: (id: string) => api.get<CreativeTask>(`/v1/creative/tasks/${encodeURIComponent(id)}`),
  listTasks: () => api.get<{ tasks: CreativeTask[] }>("/v1/creative/tasks"),
  // 画布持久化（user.db）
  listCanvases: () => api.get<{ canvases: CreativeCanvasRecord[] }>("/v1/creative/canvases"),
  saveCanvas: (id: string, name: string, data: CreativeCanvasConfig) =>
    api.post<{ ok: boolean }>("/v1/creative/canvases", { id, name, data }),
  deleteCanvas: (id: string) =>
    api.delete<{ ok: boolean }>(`/v1/creative/canvases/${encodeURIComponent(id)}`),
  getDefaults: () => api.get<{ defaults: CreativeDefaults }>("/v1/creative/defaults"),
  saveDefaults: (defaults: CreativeDefaults) =>
    api.put<{ ok: boolean }>("/v1/creative/defaults", defaults),
};
