import { api } from "./client";
import type {
  CatalogResponse,
  CreateModelBody,
  FetchedModelDTO,
  PatchModelBody,
  ProvidersCatalogResponse,
  SyncProviderResponse,
  TestModelResult,
} from "../types/models";

// 模型域类型已收敛至 src/types/models.ts（单源），此处 type 再导出以保持
// 既有 import 路径（`from "../api/models"`）不破；本文件只保留请求函数。
export type {
  ModelKind,
  CreativeTaskType,
  ModelPrice,
  ReasoningEffort,
  ReasoningEffortsMap,
  ModelFamily,
  SamplingParamsDTO,
  ReasoningCapsDTO,
  ModelCapsDTO,
  FetchedModelDTO,
  ModelEntryDTO,
  ProviderModelDTO,
  RichModelDTO,
  ProviderItem,
  ModelRecordDTO,
  ModelRecordWire,
  EffectiveRequestConfig,
  ProvidersCatalogResponse,
  CreateModelBody,
  PatchModelBody,
  CatalogCandidateDTO,
  CatalogResponse,
  SyncProviderResponse,
  TestModelResult,
  ProviderRowDTO,
  ModelPolicy,
  ModelOption,
} from "../types/models";

/** GET /v1/models 线格式（P1 起并行下发：legacy providers[] + models 表平铺视图；
 *  P2-d-1 起带全量场景策略 policy，三键齐全未配置为 null）。 */
export interface ModelsListResponse {
  providers?: import("../types/models").ProviderItem[];
  models?: import("../types/models").ModelRecordWire[];
  default_model?: string | null;
  policy?: Partial<Record<"conversation" | "autotitle" | "embedding", string | null>>;
}

export const modelsApi = {
  /** GET /v1/models：模型目录（全应用唯一调用点在 modelCatalogStore）。 */
  list: () => api.get<ModelsListResponse>("/v1/models"),

  // ── 模型级 CRUD（P1-c）──
  /** POST /v1/models：新增模型记录（base_url/protocol 缺省继承服务商行）。 */
  createModel: (body: CreateModelBody) => api.post<unknown>("/v1/models", body),
  /** PATCH /v1/models/{id}：白名单部分更新（未改字段不提交）。 */
  patchModel: (id: string, body: PatchModelBody) =>
    api.patch<unknown>(`/v1/models/${encodeURIComponent(id)}`, body),
  /** DELETE /v1/models/{id}：删除模型（返回被清退的策略场景）。 */
  deleteModel: (id: string) =>
    api.delete<{ ok: boolean; deleted: string; affected_policies?: string[]; creative_defaults_purged?: number }>(
      `/v1/models/${encodeURIComponent(id)}`,
    ),
  /** POST /v1/models/{target}/test：模型级连通性测试（生效配置 + 该模型密钥）。 */
  testModel: (target: string) =>
    api.post<TestModelResult>(`/v1/models/${encodeURIComponent(target)}/test`, {}),
  /** POST /v1/models/catalog：目录发现（只列不写，条目带 added 标记）。
   *  失败按错误体 code 结构化分级（auth_failed / unreachable / …），由调用方映射文案。 */
  catalog: (body: { provider_name: string; api_key?: string; base_url?: string; protocol?: string }) =>
    api.post<CatalogResponse>("/v1/models/catalog", body),

  // ── 供应商行（P1-d：providers 表 = 可维护常量表）──
  /** GET /v1/providers：行全量 + 支持协议清单（协议下拉唯一来源）。 */
  listProviderRows: () => api.get<ProvidersCatalogResponse>("/v1/providers"),
  /** POST /v1/providers：新增 custom 行（重名 409）。 */
  createProviderRow: (body: { name: string; display_name?: string; base_url?: string; protocol?: string; api_key?: string }) =>
    api.post<{ ok: boolean; name: string }>("/v1/providers", body),
  /** DELETE /v1/providers/{name}：仅 custom 行可删（builtin 403；组内有模型 409）。 */
  deleteProviderRow: (name: string) =>
    api.delete<{ ok: boolean; deleted: string }>(`/v1/providers/${encodeURIComponent(name)}`),
  /** PUT /v1/providers/{name}/key：组级更新 Key（重写组内继承模型的键，覆盖键不受影响）。 */
  updateProviderKey: (name: string, apiKey: string) =>
    api.put<{ ok: boolean; updated: number }>(`/v1/providers/${encodeURIComponent(name)}/key`, { api_key: apiKey }),
  /** POST /v1/providers/{name}/sync：统一「刷新目录」（已知厂商原生目录 / custom 回退
   *  OpenAI 兼容拉取；upsert 只增改不删，本地覆盖不受影响，P1-5）。 */
  syncProviderModels: (name: string) =>
    api.post<SyncProviderResponse>(`/v1/providers/${encodeURIComponent(name)}/sync`, {}),

  // ── 全局默认与目录拉取（既有契约）──
  setDefault: (providerModel: string) =>
    api.post<void>("/v1/models/default", { model: providerModel }),
  /** PUT /v1/model-policy：写单场景策略（`model_id: null` 清空；P2-d-1）。
   *  对话场景仍走 setDefault（「选择即设默认」同一写入口，后端单源 policy 表）。 */
  setPolicy: (scene: "autotitle" | "embedding", modelId: string | null) =>
    api.put<unknown>("/v1/model-policy", { scene, model_id: modelId }),
  fetchModels: (body: { base_url?: string; api_key?: string; provider?: string }) =>
    api.post<{ ok: boolean; models?: FetchedModelDTO[]; message?: string }>("/v1/models/fetch", body),
};
