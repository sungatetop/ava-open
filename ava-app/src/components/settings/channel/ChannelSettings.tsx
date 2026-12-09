import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ShieldCheck, Loader2, Monitor } from "lucide-react";
import { channelsApi } from "../../../api/channels";
import { ChannelConfig } from "../../../types/channel";
import { useToastStore } from "../../../store/toastStore";
import { useChannelActions } from "./useChannelActions";
import { WechatSettings } from "./WechatSettings";
import { DingTalkSettings } from "./DingTalkSettings";
import { FeishuSettings } from "./FeishuSettings";

/** 渠道设置总览：三平台独立设置组件 + 微信扫码登录 + 路由与鉴权。 */
export function ChannelSettings() {
  const { addToast } = useToastStore();
  const { channels, config, busy, refresh, start, stop, removeWechat, removeDingtalk, removeFeishu } =
    useChannelActions({ pollingMs: 5000 });
  const [allowlist, setAllowlist] = useState("");
  const [requireMention, setRequireMention] = useState(false);
  const [commandPrefix, setCommandPrefix] = useState("");
  /** 保持电脑唤醒开关；null = 不可用（浏览器 dev 非 Tauri 环境，隐藏开关）。 */
  const [keepAwake, setKeepAwake] = useState<boolean | null>(null);
  const [savingRouting, setSavingRouting] = useState(false);

  /** 将服务端配置同步到路由与鉴权表单。 */
  const syncForm = useCallback((cfg: ChannelConfig | null) => {
    setAllowlist((cfg?.allowlist || []).join("\n"));
    setRequireMention(!!cfg?.requireMention);
    setCommandPrefix(cfg?.commandPrefix || "");
  }, []);

  useEffect(() => {
    void refresh().then(syncForm);
    // 非 Tauri（浏览器 dev）环境下 invoke 失败 → keepAwake 保持 null，开关隐藏。
    invoke<boolean>("get_keep_awake")
      .then((v) => setKeepAwake(v))
      .catch(() => setKeepAwake(null));
  }, [refresh, syncForm]);

  const infoOf = (key: string) => channels.find((c) => c.channel === key);

  /** 切换保持电脑唤醒（Tauri 壳层 SetThreadExecutionState / IOPMAssertion）。 */
  const handleToggleKeepAwake = async () => {
    const next = !keepAwake;
    try {
      await invoke("set_keep_awake", { enabled: next });
      setKeepAwake(next);
    } catch (err) {
      addToast("error", "设置失败", String(err));
    }
  };

  const handleSaveRouting = async () => {
    setSavingRouting(true);
    try {
      const next = JSON.parse(JSON.stringify(config || {})) as Record<string, any>;
      next.allowlist = allowlist
        .split("\n")
        .map((s) => s.trim())
        .filter(Boolean);
      next.requireMention = requireMention;
      next.commandPrefix = commandPrefix.trim() || null;
      await channelsApi.saveConfig(next);
      addToast("success", "已保存", "路由与鉴权配置已保存。");
      syncForm(await refresh());
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSavingRouting(false);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">渠道接入</h2>
        <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
          连接微信 / 钉钉 / 飞书，将外部聊天消息接入 AI 会话。
        </p>
      </div>

      <div className="flex-1 overflow-y-auto p-6 custom-scrollbar">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 渠道列表：单容器 + 分隔线（对齐办公助理参考稿） */}
          <section className="divide-y divide-[var(--color-border-subtle)] rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)]">
            <WechatSettings
              info={infoOf("wechat")}
              hasToken={!!config?.wechat?.hasToken}
              busy={busy.wechat || ""}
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
              onStart={() => start("feishu")}
              onStop={() => stop("feishu")}
              onRemove={removeFeishu}
              onConnected={refresh}
            />
          </section>

          {/* 路由与鉴权 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <ShieldCheck size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">路由与鉴权</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">
                  控制哪些消息能触发 AI 响应，以及群聊的响应条件。
                </p>
              </div>
            </div>

            <div className="flex flex-col gap-3">
              <div className="flex items-center gap-2">
                <span className="w-24 shrink-0 text-xs text-[var(--color-text-tertiary)]">发送者白名单</span>
                <textarea
                  value={allowlist}
                  onChange={(e) => setAllowlist(e.target.value)}
                  rows={3}
                  placeholder={"每行一个发送者 ID，留空 = 允许所有\n例如：\nou_xxx\nwxid_xxx"}
                  className="flex-1 resize-none field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none transition-all placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                />
              </div>
              <div className="flex items-center gap-2">
                <span className="w-24 shrink-0 text-xs text-[var(--color-text-tertiary)]">指令前缀</span>
                <input
                  type="text"
                  value={commandPrefix}
                  onChange={(e) => setCommandPrefix(e.target.value)}
                  placeholder="如 ! 或 /（可选）"
                  className="h-9 flex-1 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-all placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                />
              </div>
              <div className="flex items-center justify-between">
                <div className="text-sm text-[var(--color-text-secondary)]">
                  群聊需 @ 机器人（或指令前缀）才响应
                </div>
                <button
                  onClick={() => setRequireMention((v) => !v)}
                  aria-label="群聊 @ 唤醒"
                  className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors ${
                    requireMention
                      ? "bg-[var(--color-accent)]"
                      : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                  }`}
                  aria-pressed={requireMention}
                >
                  <span
                    className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                      requireMention ? "translate-x-6" : "translate-x-1"
                    }`}
                  />
                </button>
              </div>
              <div className="flex justify-end">
                <button
                  onClick={handleSaveRouting}
                  disabled={savingRouting}
                  className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                >
                  {savingRouting ? <Loader2 size={14} className="animate-spin" /> : null}
                  保存路由配置
                </button>
              </div>
            </div>
          </section>

          {/* 保持电脑唤醒（桌面壳层能力；浏览器 dev 下 invoke 失败，隐藏） */}
          {keepAwake !== null && (
            <section className="flex items-center justify-between surface-panel surface-border-default">
              <div className="flex items-center gap-3">
                <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                  <Monitor size={16} />
                </div>
                <div>
                  <h4 className="text-base font-semibold text-[var(--color-text-primary)]">
                    保持电脑唤醒
                  </h4>
                  <p className="mt-0.5 text-xs text-[var(--color-text-secondary)]">
                    开启后电脑不会自动睡眠，保证消息随时能收到、定时任务不中断（屏幕仍可正常息屏）。
                  </p>
                </div>
              </div>
              <button
                onClick={handleToggleKeepAwake}
                aria-label="保持电脑唤醒"
                aria-pressed={keepAwake}
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors ${
                  keepAwake
                    ? "bg-[var(--color-accent)]"
                    : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                }`}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    keepAwake ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
