import { useEffect } from "react";
import { Modal } from "../../common/Modal";
import { useChannelActions } from "./useChannelActions";
import { WechatSettings } from "./WechatSettings";
import { DingTalkSettings } from "./DingTalkSettings";
import { FeishuSettings } from "./FeishuSettings";

interface ChannelQuickConnectProps {
  isOpen: boolean;
  onClose: () => void;
}

/** 渠道快捷连接弹窗（侧边栏手机 icon 入口）：直接复用设置页渠道行组件（连接按钮 / 已连接状态 + 账号菜单 / 扫码绑定），不含路由与鉴权配置。 */
export function ChannelQuickConnect({ isOpen, onClose }: ChannelQuickConnectProps) {
  const { channels, config, busy, refresh, start, stop, removeWechat, removeDingtalk, removeFeishu } =
    useChannelActions();

  // 每次打开拉取最新渠道配置与状态，已绑定渠道直接展示连接态。
  useEffect(() => {
    if (isOpen) void refresh();
  }, [isOpen, refresh]);

  const infoOf = (key: string) => channels.find((c) => c.channel === key);

  return (
    <Modal isOpen={isOpen} onClose={onClose} title="连接消息渠道" size="lg" hideFooter>
      {/* -mx-5 抵消 Modal 内容区 padding，行文字与 header 标题左对齐，分隔线贯穿弹窗全宽 */}
      <div className="-mx-5 flex flex-col divide-y divide-[var(--color-border-subtle)]">
        <WechatSettings
          info={infoOf("wechat")}
          hasToken={!!config?.wechat?.hasToken}
          busy={busy.wechat || ""}
          inlineActions
          onStart={() => start("wechat")}
          onStop={() => stop("wechat")}
          onRemove={removeWechat}
          onLoggedIn={refresh}
        />

        <DingTalkSettings
          info={infoOf("dingtalk")}
          clientId={config?.dingtalk?.clientId || ""}
          hasClientSecret={!!config?.dingtalk?.hasClientSecret}
          busy={busy.dingtalk || ""}
          inlineActions
          onStart={() => start("dingtalk")}
          onStop={() => stop("dingtalk")}
          onRemove={removeDingtalk}
          onConnected={refresh}
        />

        <FeishuSettings
          info={infoOf("feishu")}
          appId={config?.feishu?.appId || ""}
          hasAppSecret={!!config?.feishu?.hasAppSecret}
          busy={busy.feishu || ""}
          inlineActions
          onStart={() => start("feishu")}
          onStop={() => stop("feishu")}
          onRemove={removeFeishu}
          onConnected={refresh}
        />
      </div>
    </Modal>
  );
}
