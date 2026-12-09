// 企业版认证（ava_square 账号权威源）相关类型。
// 契约：docs/ava-square/solutions/enterprise-registration-impl-plan.md 第 5.3 / 5.6.4 节。

/** 注册权威源（决策 D5）：local = ava-server 本地账号；square = 企业 ava_square。 */
export type AuthAuthority = "local" | "square";

/** GET /v1/auth/authority 响应：注册权威源与企业广场地址。 */
export interface AuthorityInfo {
  authority: AuthAuthority;
  registry_url: string | null;
}

/** 企业广场注册策略。 */
export interface EnterpriseRegistrationPolicy {
  open: boolean;
  auto_approve: boolean;
}

/** GET /v1/auth/enterprise/server-info 响应：企业广场公开服务信息。 */
export interface EnterpriseServerInfo {
  server_name: string;
  version?: string;
  registration: EnterpriseRegistrationPolicy;
}

/** POST /v1/auth/enterprise/register 请求体；仅登录页企业面板首连携带 registry_url，主表单不传（后端读配置）。 */
export interface EnterpriseRegisterPayload {
  registry_url?: string;
  email: string;
  phone: string;
  password: string;
  name: string;
  dept?: string;
  position?: string;
}

/** POST /v1/auth/enterprise/login 请求体：account 可填手机号或邮箱（决策 D9），二者至少提供一个。 */
export interface EnterpriseLoginPayload {
  registry_url?: string;
  account?: string;
  email?: string;
  password: string;
  remember?: boolean;
}

/** 企业注册 202 待审批响应：不建立会话，停留在登录页等待管理员审批。 */
export interface EnterprisePendingResponse {
  status: "pending";
  message: string;
}

/** 广场积分余额（square `GET /square/v1/gateway/my/credits` 的 data 分节，经 sidecar 透传）。 */
export interface SquareCredits {
  /** 账期月份（YYYY-MM，月度惰性开户/清零重发由 square 裁决）。 */
  month: string;
  /** 当前余额（积分）。 */
  balance_credits: number;
  /** 本月累计发放（积分）。 */
  granted_credits: number;
  /** 本月累计消耗（积分）。 */
  consumed_credits: number;
  /** 新账号默认月度额度（积分）。 */
  default_monthly_credits: number;
  /** 最近积分流水（≤20 条，delta_mcr / 1000 = 积分；正=入账，负=出账/过期）。 */
  transactions?: SquareCreditTransaction[];
}

/** 积分流水条目（credit_transactions 行，MCR 口径字段经注释换算）。 */
export interface SquareCreditTransaction {
  id: string;
  /** 变动量（MCR，1000 = 1 积分；正=入账，负=出账/过期）。 */
  delta_mcr: number;
  /** 事由：consume | admin_grant | admin_adjust | monthly_grant | expire | skill_publish | skill_usage。 */
  reason: string;
  ref_type: string | null;
  ref_id: string | null;
  /** 变动后余额（MCR）。 */
  balance_after_mcr: number;
  note: string | null;
  created_at: string;
}

/** 按模型用量分布条目（square my/usage 的 by_model，积分口径，已除 1000）。 */
export interface SquareUsageByModel {
  model_id: string;
  calls: number;
  tokens: number;
  credits: number;
  unpriced_calls: number;
}

/** 按日用量趋势条目（square my/usage 的 daily，积分口径）。 */
export interface SquareUsageDaily {
  day: string;
  calls: number;
  tokens: number;
  credits: number;
}

/** 广场用量统计（square `GET /square/v1/gateway/my/usage?days=N` 的 data 分节）。 */
export interface SquareUsage {
  by_model: SquareUsageByModel[];
  daily: SquareUsageDaily[];
}

/** sidecar 原样透传的 square 响应信封（扁平 `{status, data}` 契约）。 */
export interface SquareCreditsEnvelope {
  status: string;
  data: SquareCredits;
}

/** sidecar 原样透传的 square 用量响应信封。 */
export interface SquareUsageEnvelope {
  status: string;
  data: SquareUsage;
}

/** 逐条用量明细行（square my/usage/logs，一次 LLM 调用一行，积分口径已除 1000）。 */
export interface SquareUsageLog {
  id: number;
  /** 调用时间（RFC3339）。 */
  ts: string;
  /** 模型 ID（对用户展示的模型名）。 */
  model_id: string;
  /** 调用类型：chat | embeddings | image_generation | tts 等。 */
  kind: string;
  prompt_tokens: number;
  completion_tokens: number;
  /** 本次调用消耗积分（未计价调用为 0）。 */
  credits: number;
  /** 计价状态：priced | unpriced。 */
  pricing_status: string;
  /** 最后一条用户消息摘要（≤120 字符；非对话调用或旧数据为 null）。 */
  prompt_snippet: string | null;
}

/** 逐条用量明细分页（square my/usage/logs 的 data 分节）。 */
export interface SquareUsageLogs {
  logs: SquareUsageLog[];
  total: number;
  page: number;
  page_size: number;
}

/** sidecar 原样透传的 square 逐条用量明细响应信封。 */
export interface SquareUsageLogsEnvelope {
  status: string;
  data: SquareUsageLogs;
}
