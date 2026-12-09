import { api } from "./client";
import type { AgentDef, AgentDetail, AgentInput, AgentSource } from "../types/agent";

export const agentsApi = {
  list: (source?: AgentSource) =>
    api.get<AgentDef[]>(`/v1/agents${source ? `?source=${source}` : ""}`),
  get: (type: string) => api.get<AgentDetail>(`/v1/agents/${encodeURIComponent(type)}`),
  create: (input: AgentInput) => api.post<AgentDef>("/v1/agents", input),
  update: (type: string, input: AgentInput) =>
    api.patch<AgentDef>(`/v1/agents/${encodeURIComponent(type)}`, input),
  remove: (type: string) => api.delete<{ ok: boolean }>(`/v1/agents/${encodeURIComponent(type)}`),
  // 头像上传（raw body，前端已压缩为正方形；返回 /v1/agents/avatars/ 相对 URL，直接存入 avatar 字段）
  uploadAvatar: (blob: Blob, ext: "webp" | "jpeg" | "png") =>
    api.postRaw<{ url: string }>(
      `/v1/agents/avatars?ext=${ext}`,
      blob,
      ext === "png" ? "image/png" : ext === "webp" ? "image/webp" : "image/jpeg",
    ),
};
