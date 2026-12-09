import { useState } from "react";
import { Loader2, Play, RefreshCw, Square, Trash2 } from "lucide-react";
import { ChannelInfo } from "../../../types/channel";
import { Modal } from "../../common/Modal";
import { ChannelCard, ChannelInlineActions, ChannelMenu, CHANNEL_CONNECT_BUTTON_CLASS, ChannelMenuItem } from "./ChannelCard";
import { ChannelLogo } from "./ChannelLogo";
import { FeishuQrLogin } from "./FeishuQrLogin";

interface FeishuSettingsProps {
  info?: ChannelInfo;
  appId: string;
  hasAppSecret: boolean;
  busy: string;
  /** 操作按钮平铺展示（不折叠进 ⋯ 菜单），快捷连接弹窗使用。 */
  inlineActions?: boolean;
  onStart: () => void;
  onStop: () => void;
  /** 移除账号：停连接 + 清配置与密钥（服务端 /v1/channels/feishu/remove）。 */
  onRemove: () => void;
  /** 扫码连接成功后刷新渠道状态。 */
  onConnected: () => void;
}

/** 连接态 → 行尾状态文案（绿=已连接 / 蓝=待生效 / 黄=需重新授权 / 灰=未连接）。 */
const STATUS_LABEL: Record<string, string> = {
  connected: "已连接",
  pending: "待生效",
  reauth_required: "需重新授权",
  paused: "已暂停",
  not_configured: "未连接",
};

/** 飞书渠道设置：单行（logo + 账号/引导文案 + 账号菜单/连接按钮）。 */
export function FeishuSettings({
  info,
  appId,
  hasAppSecret,
  busy,
  inlineActions,
  onStart,
  onStop,
  onRemove,
  onConnected,
}: FeishuSettingsProps) {
  const [showQr, setShowQr] = useState(false);
  const [qrReauth, setQrReauth] = useState(false);
  const [showRemoveConfirm, setShowRemoveConfirm] = useState(false);

  // 每平台限 1 个账号：已配置凭证即视为已连接。
  const connected = hasAppSecret && !!appId.trim();
  const connectionState = info?.connectionState ?? "not_configured";
  const statusLabel = STATUS_LABEL[connectionState] ?? STATUS_LABEL.not_configured;
  const enabled = info?.enabled ?? false;

  const menuItems: ChannelMenuItem[] = [
    enabled
      ? {
          label: "停止",
          icon:
            busy === "stop" ? <Loader2 size={14} className="animate-spin" /> : <Square size={14} />,
          disabled: !!busy,
          onSelect: onStop,
        }
      : {
          label: "启动",
          icon:
            busy === "start" ? <Loader2 size={14} className="animate-spin" /> : <Play size={14} />,
          disabled: !!busy,
          onSelect: onStart,
        },
    {
      label: "重新授权",
      icon: <RefreshCw size={14} />,
      onSelect: () => {
        setQrReauth(true);
        setShowQr(true);
      },
    },
    {
      label: "移除账号",
      icon: <Trash2 size={14} />,
      danger: true,
      onSelect: onRemove,
    },
  ];

  return (
    <ChannelCard
      label="飞书"
      icon={<ChannelLogo channel="feishu" size={24} />}
      statusText={connected ? `${statusLabel} · ${enabled ? "运行中" : "已停止"}` : undefined}
      subtitle={connected ? appId : "飞书扫码，自动创建应用开通权限"}
      subtitleMono={connected}
      action={
        connected ? (
          inlineActions ? (
            <ChannelInlineActions items={menuItems} />
          ) : (
            <ChannelMenu items={menuItems} />
          )
        ) : (
          <button
            onClick={() => {
              setQrReauth(false);
              setShowQr(true);
            }}
            className={CHANNEL_CONNECT_BUTTON_CLASS}
          >
            连接飞书
          </button>
        )
      }
    >
      {/* 扫码接入弹窗（连接 / 重新授权共用，reauth 模式携带已有 appId） */}
      <Modal
        isOpen={showQr}
        onClose={() => setShowQr(false)}
        title={qrReauth ? "重新授权飞书" : "连接飞书"}
        size="sm"
        hideFooter
        closeOnEsc={false}
      >
        <FeishuQrLogin
          reauth={qrReauth}
          onConnected={onConnected}
          onClose={() => setShowQr(false)}
        />
      </Modal>

      {/* 移除账号确认 */}
      <Modal
        isOpen={showRemoveConfirm}
        onClose={() => setShowRemoveConfirm(false)}
        title="移除飞书账号"
        type="warning"
        message="移除后将停止连接，并清除本机保存的凭证与配置，需要重新扫码接入。确定移除？"
        confirmText="移除"
        onConfirm={() => {
          setShowRemoveConfirm(false);
          onRemove();
        }}
      />
    </ChannelCard>
  );
}
