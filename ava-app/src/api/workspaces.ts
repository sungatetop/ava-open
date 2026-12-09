import { api } from "./client";
import { normalizePath } from "../utils/workspace";

export interface Workspace {
  id: string;
  path: string;
  name: string;
}

export interface WorkspaceDto extends Workspace {
  created_at?: string;
  session_count?: number;
}

function normalizeWorkspace(w: WorkspaceDto): WorkspaceDto {
  return { ...w, path: normalizePath(w.path) };
}

export const workspacesApi = {
  list: async () => (await api.get<WorkspaceDto[]>("/v1/workspaces")).map(normalizeWorkspace),
  create: async (path: string) => normalizeWorkspace(await api.post<WorkspaceDto>("/v1/workspaces", { path: normalizePath(path) })),
  remove: (id: string) => api.delete<{ ok: boolean }>(`/v1/workspaces/${encodeURIComponent(id)}`),
  /** 重命名工作空间显示名（仅注册表 name，不动目录与已有会话）。 */
  rename: (id: string, name: string) =>
    api.put<WorkspaceDto>(`/v1/workspaces/${encodeURIComponent(id)}/name`, { name }),
  /** 上报当前激活工作空间（渠道入站会话归属）。 */
  setActive: (path: string | null) =>
    api.put<{ ok: boolean; path?: string | null }>("/v1/workspaces/active", { path: path ? normalizePath(path) : null }),
  getActive: async () => {
    const res = await api.get<{ path: string | null }>("/v1/workspaces/active");
    return { path: res.path ? normalizePath(res.path) : null };
  },
};
