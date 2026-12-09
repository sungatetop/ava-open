import { useCallback, useEffect, useRef, useState } from "react";
import { channelsApi } from "../../../api/channels";
import { ChannelConfig, ChannelInfo } from "../../../types/channel";
import { useToastStore } from "../../../store/toastStore";

const LABELS: Record<string, string> = {
  wechat: "微信",
  dingtalk: "钉钉",
  feishu: "飞书",
};

interface UseChannelActionsOptions {
  /** 连接态轮询间隔（毫秒）；不传则不轮询。 */
  pollingMs?: number;
}

/** 渠道数据与操作共享 hook：设置页与快捷连接弹窗复用同一套加载/启停/移除逻辑。 */
export function useChannelActions({ pollingMs }: UseChannelActionsOptions = {}) {
  const { addToast } = useToastStore();
  const [channels, setChannels] = useState<ChannelInfo[]>([]);
  const [config, setConfig] = useState<ChannelConfig | null>(null);
  const [busy, setBusy] = useState<Record<string, string>>({});
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const refresh = useCallback(async (): Promise<ChannelConfig | null> => {
    try {
      const [c, cfg] = await Promise.all([channelsApi.list(), channelsApi.getConfig()]);
      if (mountedRef.current) {
        setChannels(c.channels);
        setConfig(cfg);
      }
      return cfg;
    } catch (err) {
      addToast("error", "加载渠道失败", String(err));
      return null;
    }
  }, [addToast]);

  // 连接态轮询：仅更新渠道列表，不覆盖表单输入（连接态 pending → connected 需非操作时刻刷新）。
  useEffect(() => {
    if (!pollingMs) return;
    const timer = window.setInterval(async () => {
      try {
        const c = await channelsApi.list();
        if (mountedRef.current) setChannels(c.channels);
      } catch {
        // 轮询失败静默忽略（网络瞬态 / 边车重启中）。
      }
    }, pollingMs);
    return () => window.clearInterval(timer);
  }, [pollingMs]);

  const setBusyKey = (key: string, val: string) => setBusy((p) => ({ ...p, [key]: val }));

  const start = useCallback(
    async (key: string) => {
      setBusyKey(key, "start");
      try {
        await channelsApi.start(key);
        addToast("success", "已启动", `${LABELS[key]}渠道已启动。`);
        void refresh();
      } catch (err) {
        addToast("error", "启动失败", String(err));
      } finally {
        setBusyKey(key, "");
      }
    },
    [addToast, refresh],
  );

  const stop = useCallback(
    async (key: string) => {
      setBusyKey(key, "stop");
      try {
        await channelsApi.stop(key);
        addToast("success", "已停止", `${LABELS[key]}渠道已停止。`);
        void refresh();
      } catch (err) {
        addToast("error", "停止失败", String(err));
      } finally {
        setBusyKey(key, "");
      }
    },
    [addToast, refresh],
  );

  /** 移除微信账号：停连接 + 清配置与 token，需重新扫码接入。 */
  const removeWechat = useCallback(async () => {
    setBusyKey("wechat", "remove");
    try {
      await channelsApi.wechatRemove();
      addToast("success", "已移除", "微信账号已解绑，可重新扫码接入。");
      void refresh();
    } catch (err) {
      addToast("error", "移除失败", String(err));
    } finally {
      setBusyKey("wechat", "");
    }
  }, [addToast, refresh]);

  /** 移除钉钉账号：停连接 + 清配置与密钥，需重新扫码接入。 */
  const removeDingtalk = useCallback(async () => {
    setBusyKey("dingtalk", "remove");
    try {
      await channelsApi.dingtalkRemove();
      addToast("success", "已移除", "钉钉账号已解绑，可重新扫码接入。");
      void refresh();
    } catch (err) {
      addToast("error", "移除失败", String(err));
    } finally {
      setBusyKey("dingtalk", "");
    }
  }, [addToast, refresh]);

  /** 移除飞书账号：停连接 + 清配置与密钥，需重新扫码接入。 */
  const removeFeishu = useCallback(async () => {
    setBusyKey("feishu", "remove");
    try {
      await channelsApi.feishuRemove();
      addToast("success", "已移除", "飞书账号已解绑，可重新扫码接入。");
      void refresh();
    } catch (err) {
      addToast("error", "移除失败", String(err));
    } finally {
      setBusyKey("feishu", "");
    }
  }, [addToast, refresh]);

  return { channels, config, busy, refresh, start, stop, removeWechat, removeDingtalk, removeFeishu };
}
