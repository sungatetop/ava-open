// 外部聊天渠道（微信/钉钉/飞书）类型定义。
// 镜像 ava-server 的 /v1/channels/* 端点响应结构。

/** 渠道能力矩阵（镜像 ChannelCapabilities）。 */
export interface ChannelCapabilitiesDTO {
  chat?: boolean;
  group_chat?: boolean;
  card?: boolean;
  typing?: boolean;
  file?: boolean;
  voice?: boolean;
  topic?: boolean;
}

/** 渠道连接态（绿=connected / 蓝=pending 待生效 / 黄=reauth_required / 灰=paused、not_configured）。 */
export type ChannelConnectionState =
  | "connected"
  | "pending"
  | "reauth_required"
  | "paused"
  | "not_configured"
  | string;

/** 单个渠道状态摘要（GET /v1/channels）。 */
export interface ChannelInfo {
  channel: string;
  enabled: boolean;
  registered: boolean;
  connectionState?: ChannelConnectionState;
  capabilities?: ChannelCapabilitiesDTO | null;
}

/** 渠道配置（非敏感字段，敏感凭据以 hasXxx 布尔位指示）。 */
export interface ChannelConfig {
  wechat?: {
    isEnabled: boolean;
    baseUrl?: string | null;
    hasToken: boolean;
  } | null;
  dingtalk?: {
    clientId: string;
    isEnabled: boolean;
    hasClientSecret: boolean;
  } | null;
  feishu?: {
    appId: string;
    isEnabled: boolean;
    hasAppSecret: boolean;
  } | null;
  /** 允许触发响应的发送者 ID 白名单（空 = 允许所有）。 */
  allowlist?: string[];
  /** 群聊是否要求 @ 机器人（或指令前缀）才响应。 */
  requireMention?: boolean;
  /** 响应触发指令前缀（如 ! /），requireMention 时与 @ 二选一。 */
  commandPrefix?: string | null;
}

/** 微信扫码登录状态（GET /v1/channels/wechat/qr/status）。 */
export interface WechatQrStatus {
  status: "idle" | "wait" | "scaned_but_redirect" | "confirmed" | "expired" | string;
  qrcode?: string;
  scan_url?: string;
  bot_token?: string;
  baseurl?: string;
  ilink_user_id?: string;
  [key: string]: unknown;
}

/** 飞书扫码注册状态（GET /v1/channels/feishu/register/status）。 */
export type FeishuRegisterStatus =
  | "idle"
  | "qr_ready"
  | "polling"
  | "connected"
  | "denied"
  | "expired"
  | string;

/** 飞书扫码注册状态响应。 */
export interface FeishuRegisterStatusDTO {
  status: FeishuRegisterStatus;
  qr_url?: string;
  user_code?: string;
  app_id?: string | null;
  error?: string | null;
  /** 二维码剩余有效秒数。 */
  expires_in?: number;
}

/** 发起飞书扫码注册响应（POST /v1/channels/feishu/register/start）。 */
export interface FeishuRegisterStartDTO {
  qr_url: string;
  user_code: string;
  /** 二维码有效秒数（默认 600）。 */
  expires_in: number;
}

/** 钉钉扫码注册状态（GET /v1/channels/dingtalk/register/status）。 */
export type DingtalkRegisterStatus =
  | "idle"
  | "qr_ready"
  | "polling"
  | "connected"
  | "denied"
  | "expired"
  | string;

/** 钉钉扫码注册状态响应（无 user_code：平台不返回确认码字段）。 */
export interface DingtalkRegisterStatusDTO {
  status: DingtalkRegisterStatus;
  qr_url?: string;
  app_id?: string | null;
  error?: string | null;
  /** 二维码剩余有效秒数。 */
  expires_in?: number;
}

/** 发起钉钉扫码注册响应（POST /v1/channels/dingtalk/register/start）。 */
export interface DingtalkRegisterStartDTO {
  qr_url: string;
  /** 二维码有效秒数（服务端收敛为 600）。 */
  expires_in: number;
}
