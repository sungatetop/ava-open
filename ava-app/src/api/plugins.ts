import { api } from "./client";
import type { PluginInfo } from "../types/plugin";

interface PluginListResponse {
  plugins: PluginInfo[];
}

export const pluginsApi = {
  list: () => api.get<PluginListResponse>("/v1/plugins"),
  listBuiltin: () => api.get<PluginListResponse>("/v1/plugins/builtin"),
  get: (id: string) => api.get<PluginInfo>(`/v1/plugins/${encodeURIComponent(id)}`),
  install: (sourcePath: string, scope: string) =>
    api.post<PluginInfo>("/v1/plugins/install", { sourcePath, scope }),
  installBuiltin: (name: string, scope: string) =>
    api.post<PluginInfo>("/v1/plugins/builtin/install", { name, scope }),
  setEnabled: (id: string, enabled: boolean) =>
    api.post<void>(`/v1/plugins/${encodeURIComponent(id)}/enabled`, { enabled }),
  remove: (id: string) => api.delete<void>(`/v1/plugins/${encodeURIComponent(id)}`),
  document: (id: string) =>
    api.get<{ content: string }>(`/v1/plugins/${encodeURIComponent(id)}/document`),
  getConfig: (id: string) =>
    api.get<{ config: Record<string, unknown> }>(`/v1/plugins/${encodeURIComponent(id)}/config`),
  setConfig: (id: string, config: unknown) =>
    api.put<void>(`/v1/plugins/${encodeURIComponent(id)}/config`, { config }),
};
