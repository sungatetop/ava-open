// 外部聊天渠道（微信/钉钉/飞书）API。
// 对接 ava-server 的 /v1/channels/* 端点。
// 敏感凭据走 /secret 端点，前端不回显明文，仅显示 hasXxx 状态。

import { api } from "./client";
import {
  ChannelConfig,
  ChannelInfo,
  DingtalkRegisterStartDTO,
  DingtalkRegisterStatusDTO,
  FeishuRegisterStartDTO,
  FeishuRegisterStatusDTO,
  WechatQrStatus,
} from "../types/channel";

export const channelsApi = {
  /** 列出所有渠道及其启停/注册状态、能力矩阵。 */
  list: () => api.get<{ channels: ChannelInfo[] }>("/v1/channels"),

  /** 读取渠道配置（非敏感字段）。 */
  getConfig: () => api.get<ChannelConfig>("/v1/channels/config"),

  /** 保存渠道配置（非敏感字段）。 */
  saveConfig: (body: unknown) => api.put<{ ok: boolean }>("/v1/channels/config", body),

  /** 保存敏感凭据（token / secret）。 */
  saveSecret: (channel: string, value: string) =>
    api.post<{ ok: boolean }>(`/v1/channels/${channel}/secret`, { value }),

  /** 测试连接。 */
  test: (channel: string) => api.post<{ ok: boolean }>(`/v1/channels/${channel}/test`),

  /** 启动平台。 */
  start: (channel: string) => api.post<{ ok: boolean }>(`/v1/channels/${channel}/start`),

  /** 停止平台。 */
  stop: (channel: string) => api.post<{ ok: boolean }>(`/v1/channels/${channel}/stop`),

  /** 查询平台状态。 */
  status: (channel: string) =>
    api.get<ChannelInfo>(`/v1/channels/${channel}/status`),

  /** 生成微信扫码二维码，后台启动登录轮询。 */
  wechatQr: () =>
    api.get<{ qrcode_id: string; scan_url: string }>("/v1/channels/wechat/qr"),

  /** 查询微信扫码登录状态。 */
  wechatQrStatus: () => api.get<WechatQrStatus>("/v1/channels/wechat/qr/status"),

  /** 移除微信账号（停连接 + 删 token + 清配置，需重新扫码接入）。 */
  wechatRemove: () => api.post<{ ok: boolean }>("/v1/channels/wechat/remove"),

  /** 发起飞书扫码注册（一键创建智能体应用），返回二维码链接；reauth=true 对已有应用重走扫码确认。 */
  feishuRegisterStart: (reauth = false) =>
    api.post<FeishuRegisterStartDTO>("/v1/channels/feishu/register/start", { reauth }),

  /** 取消飞书扫码注册（停止后台轮询）。 */
  feishuRegisterCancel: () =>
    api.post<{ ok: boolean }>("/v1/channels/feishu/register/cancel"),

  /** 查询飞书扫码注册状态。 */
  feishuRegisterStatus: () =>
    api.get<FeishuRegisterStatusDTO>("/v1/channels/feishu/register/status"),

  /** 移除飞书账号（停连接 + 删密钥 + 清配置，需重新扫码接入）。 */
  feishuRemove: () => api.post<{ ok: boolean }>("/v1/channels/feishu/remove"),

  /** 发起钉钉扫码注册（扫码创建企业内部应用并开通机器人能力），返回二维码链接。 */
  dingtalkRegisterStart: () =>
    api.post<DingtalkRegisterStartDTO>("/v1/channels/dingtalk/register/start"),

  /** 取消钉钉扫码注册（停止后台轮询）。 */
  dingtalkRegisterCancel: () =>
    api.post<{ ok: boolean }>("/v1/channels/dingtalk/register/cancel"),

  /** 查询钉钉扫码注册状态。 */
  dingtalkRegisterStatus: () =>
    api.get<DingtalkRegisterStatusDTO>("/v1/channels/dingtalk/register/status"),

  /** 移除钉钉账号（停连接 + 删密钥 + 清配置，需重新扫码接入）。 */
  dingtalkRemove: () => api.post<{ ok: boolean }>("/v1/channels/dingtalk/remove"),
};
