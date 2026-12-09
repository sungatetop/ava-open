// 认证（M19 账号体系）API。
// 对接 ava-server 的 /v1/auth/* 端点。
import { api } from "./client";

export interface AuthUser {
  id: string;
  username: string;
  nickname: string;
  avatar?: string | null;
  email?: string | null;
  /** 手机号（企业影子用户携带 square 手机号；本地账号可为空）。 */
  phone?: string | null;
  role: "user" | "admin";
  status: "active" | "disabled" | "pending";
  created_at: string;
  last_login_at?: string | null;
}

export interface AuthResponse {
  token: string;
  user: AuthUser;
  /** 数据目录（环境锚点）：前端以 (data_dir, user_id) 校验本地持久化态归属。 */
  data_dir: string;
}

export const authApi = {
  register: (username: string, password: string, nickname?: string) =>
    api.post<AuthResponse>("/v1/auth/register", { username, password, nickname }),
  login: (username: string, password: string, remember?: boolean) =>
    api.post<AuthResponse>("/v1/auth/login", { username, password, remember }),
  logout: () => api.post<{ ok: boolean }>("/v1/auth/logout"),
  me: () => api.get<{ user: AuthUser; data_dir: string }>("/v1/auth/me"),
  updateProfile: (patch: { nickname?: string; avatar?: string; email?: string }) =>
    api.patch<{ user: AuthUser }>("/v1/auth/me", patch),
  changePassword: (oldPassword: string, newPassword: string) =>
    api.post<{ ok: boolean }>("/v1/auth/me/password", {
      old_password: oldPassword,
      new_password: newPassword,
    }),
};
