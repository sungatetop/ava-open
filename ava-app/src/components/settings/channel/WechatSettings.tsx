import { useState } from "react";
import { Loader2, Play, RefreshCw, Square, Trash2 } from "lucide-react";
import { ChannelInfo } from "../../../types/channel";
import { Modal } from "../../common/Modal";
import { ChannelCard, ChannelInlineActions, ChannelMenu, CHANNEL_CONNECT_BUTTON_CLASS, ChannelMenuItem } from "./ChannelCard";
import { ChannelLogo } from "./ChannelLogo";
import { WechatQrLogin } from "./WechatQrLogin";

interface WechatSettingsProps {
  info?: ChannelInfo;
  hasToken: boolean;
  busy: string;
  /** 操作按钮平铺展示（不折叠进 ⋯ 菜单），快捷连接弹窗使用。 */
  inlineActions?: boolean;
  onStart: () => void;
  onStop: () => void;
  /** 移除账号：停连接 + 清配置与 token（服务端 /v1/channels/wechat/remove）。 */
  onRemove: () => void;
  onLoggedIn: () => void;
}

/** 连接态 → 行尾状态文案（绿=已连接 / 蓝=待生效 / 黄=需重新授权 / 灰=已暂停）。 */
const STATUS_LABEL: Record<string, string> = {
  connected: "已连接",
  pending: "待生效",
  reauth_required: "需重新授权",
  paused: "已暂停",
};

/** 微信渠道设置：单行（logo + 状态 + 账号菜单/连接按钮）。 */
export function WechatSettings({
  info,
  hasToken,
  busy,
  inlineActions,
  onStart,
  onStop,
  onRemove,
  onLoggedIn,
}: WechatSettingsProps) {
  const [showQr, setShowQr] = useState(false);

  const handleLoggedIn = () => {
    onLoggedIn();
    // 展示成功状态片刻后自动关闭弹窗（对齐钉钉扫码接入）。
    setTimeout(() => setShowQr(false), 1200);
  };

  const registered = info?.registered ?? false;
  const enabled = info?.enabled ?? false;
  // 已扫码注册即视为已连接；connectionState 缺失或仍为 not_configured 时兜底「已连接」。
  const stateLabel =
    info?.connectionState && info.connectionState !== "not_configured"
      ? (STATUS_LABEL[info.connectionState] ?? "已连接")
      : "已连接";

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
          disabled: !!busy || !hasToken,
          onSelect: onStart,
        },
    {
      label: "重新扫码",
      icon: <RefreshCw size={14} />,
      onSelect: () => setShowQr(true),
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
      label="微信"
      icon={<ChannelLogo channel="wechat" size={24} />}
      statusText={registered ? `${stateLabel} · ${enabled ? "运行中" : "已停止"}` : undefined}
      subtitle={registered ? "已登录" : "微信扫码登录，凭证自动保存"}
      action={
        registered ? (
          inlineActions ? (
            <ChannelInlineActions items={menuItems} />
          ) : (
            <ChannelMenu items={menuItems} />
          )
        ) : (
          <button onClick={() => setShowQr(true)} className={CHANNEL_CONNECT_BUTTON_CLASS}>
            连接微信
          </button>
        )
      }
    >
      {/* 扫码登录弹窗 */}
      <Modal
        isOpen={showQr}
        onClose={() => setShowQr(false)}
        title="微信扫码登录"
        size="sm"
        hideFooter
      >
        <WechatQrLogin onLoggedIn={handleLoggedIn} />
      </Modal>
    </ChannelCard>
  );
}
