import { api } from "./client";
import type { SquareSignatureStatus } from "../types/group";

export type SettingsSection = "permission" | "devenv" | "square" | "skillLearning" | "browser" | "telemetry" | "sandbox";

export const settingsApi = {
  /** 读取全部设置分节。 */
  get: () => api.get<Record<string, unknown>>("/v1/settings"),
  /** 更新指定分节（仅覆盖已存在的键）。 */
  updateSection: (section: SettingsSection, patch: Record<string, unknown>) =>
    api.put<Record<string, unknown>>("/v1/settings", { section, patch }),
};

/** 广场（ava_square）注册/发现 API。 */
export interface SquarePeer {
  id: string;
  card?: {
    name?: string;
    description?: string;
    url?: string;
    supportedInterfaces?: { url?: string }[];
  };
  status?: string;
  ip?: string;
  port?: number;
  last_heartbeat?: number;
  /** 头像（广场协议补充字段：卡片 iconUrl 或 ava.user.avatar 扩展）。 */
  avatar?: string | null;
  /** 卡片签名三态（阶段 6 P1）：`verified` / `none` / `invalid`；后端未返回时不显示徽标。 */
  signature_status?: SquareSignatureStatus;
}

export interface SquarePeersResponse {
  peers?: SquarePeer[];
  count?: number;
  total?: number;
  limit?: number;
  offset?: number;
}

export const squareApi = {
  /** 把本实例注册到广场。 */
  register: (payload: { registry_url: string; port: number; token?: string }) =>
    api.post<Record<string, unknown>>("/v1/a2a/square/register", payload),

  /** 从广场拉取已注册实例列表（支持分页）。 */
  peers: (registry?: string, limit = 100, offset = 0) => {
    const params = new URLSearchParams();
    if (registry) params.set("registry", registry);
    params.set("limit", String(limit));
    params.set("offset", String(offset));
    return api.get<SquarePeersResponse>(`/v1/a2a/square/peers?${params.toString()}`);
  },
};
