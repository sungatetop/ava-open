// 企业版认证 API：经 ava-server 企业认证网关代理访问 ava_square（浏览器不直连广场，方案决策 D2）。
// 契约：docs/ava-square/solutions/enterprise-registration-impl-plan.md 第 5.3 / 5.6.4 节。
import { api } from "./client";
import type { AuthResponse } from "./auth";
import type {
  AuthorityInfo,
  EnterpriseLoginPayload,
  EnterprisePendingResponse,
  EnterpriseRegisterPayload,
  EnterpriseServerInfo,
  SquareCreditsEnvelope,
  SquareUsageEnvelope,
  SquareUsageLogsEnvelope,
} from "../types/enterprise";

/** 企业注册结果：200 建立会话（与本地 /v1/auth/* 同构）或 202 待审批（不建立会话）。 */
export type EnterpriseRegisterResult = AuthResponse | EnterprisePendingResponse;

export const enterpriseApi = {
  /** 拉取注册权威源配置（读 app-settings.json 的 auth 分节）。 */
  authority: () => api.get<AuthorityInfo>("/v1/auth/authority"),
  /** 探测企业广场公开服务信息（企业名 + 注册策略）。 */
  probeServer: (registryUrl: string) =>
    api.get<EnterpriseServerInfo>(
      `/v1/auth/enterprise/server-info?registry_url=${encodeURIComponent(registryUrl)}`,
    ),
  /** 企业注册：200 → { token, user }；202 → pending（等待管理员审批）。 */
  register: (payload: EnterpriseRegisterPayload) =>
    api.post<EnterpriseRegisterResult>("/v1/auth/enterprise/register", payload),
  /** 企业登录：account = 手机号或邮箱（二选一，决策 D9）。 */
  login: (payload: EnterpriseLoginPayload) =>
    api.post<AuthResponse>("/v1/auth/enterprise/login", payload),
  /** 企业用户改密（代理层用 square JWT 转发 /square/v1/auth/password）。 */
  changePassword: (oldPassword: string, newPassword: string) =>
    api.post<{ ok: boolean }>("/v1/auth/enterprise/password", {
      old_password: oldPassword,
      new_password: newPassword,
    }),
  /** 广场积分余额（代理层用 square JWT 转发 /square/v1/gateway/my/credits，信封原样透传）。 */
  credits: () => api.get<SquareCreditsEnvelope>("/v1/square/credits"),
  /** 广场用量统计（days 天窗口聚合：按模型分布 + 按日趋势，代理层透传）。 */
  usage: (days: number) =>
    api.get<SquareUsageEnvelope>(`/v1/square/usage?days=${days}`),
  /** 逐条用量明细（days=0 表示仅今天；分页时间倒序，代理层透传）。 */
  usageLogs: (days: number, page: number, pageSize: number) =>
    api.get<SquareUsageLogsEnvelope>(
      `/v1/square/usage/logs?days=${days}&page=${page}&page_size=${pageSize}`,
    ),
};
