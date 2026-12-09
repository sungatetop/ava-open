// 通用密钥（SecretStore）API。
// 对接 ava-server 的 /v1/secrets/* 端点。
// 密钥存于 <data_dir>/secrets.json，前端仅获取 key 列表与写入/删除，不回显明文。

import { api } from "./client";

/** GET /v1/secrets 响应。 */
export interface SecretsListResponse {
  keys: string[];
}

export const secretsApi = {
  /** 列出所有已存储密钥的 key。 */
  list: () => api.get<SecretsListResponse>("/v1/secrets"),

  /** 写入/更新密钥。 */
  set: (key: string, value: string) =>
    api.post<{ ok: boolean }>(`/v1/secrets/${encodeURIComponent(key)}`, { value }),

  /** 删除密钥。 */
  del: (key: string) => api.delete<{ ok: boolean }>(`/v1/secrets/${encodeURIComponent(key)}`),
};
