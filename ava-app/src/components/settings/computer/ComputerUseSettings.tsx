import { useEffect, useRef, useState } from "react";
import {
  Monitor,
  Shield,
  MousePointerClick,
  Keyboard,
  Camera,
  Loader2,
  ShieldCheck,
  Trash2,
  PictureInPicture2,
} from "lucide-react";
import { computerUseApi, type AppConsentEntry } from "../../../api/computerUse";
import { apiErrorMessage } from "../../../api/client";
import { useToastStore } from "../../../store/toastStore";
import { MacPermissionSettings } from "./MacPermissionSettings";

/** 能力项。 */
const CAPABILITIES = [
  { icon: Camera, title: "屏幕截图", desc: "捕获当前屏幕画面，供 Agent 视觉理解界面。" },
  { icon: MousePointerClick, title: "鼠标控制", desc: "移动、点击、拖拽、滚动，操作界面元素。" },
  { icon: Keyboard, title: "键盘输入", desc: "模拟按键与文本输入，填写表单与触发快捷键。" },
];

export function ComputerUseSettings() {
  const { addToast } = useToastStore();
  const [enabled, setEnabled] = useState(false);
  const [systemInputEnabled, setSystemInputEnabled] = useState(false);
  const [previewEnabled, setPreviewEnabled] = useState(true);
  const [consents, setConsents] = useState<AppConsentEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [toggling, setToggling] = useState(false);
  const mountedRef = useRef(true);

  const fetchSettings = async () => {
    try {
      const data = await computerUseApi.get();
      if (mountedRef.current) {
        setEnabled(data.enabled);
        setSystemInputEnabled(data.system_input_enabled);
        setPreviewEnabled(data.preview_enabled);
      }
    } catch (err) {
      console.error("获取 Computer Use 设置失败:", err);
    } finally {
      if (mountedRef.current) setLoading(false);
    }
  };

  const fetchConsents = async () => {
    try {
      const data = await computerUseApi.listConsents();
      if (mountedRef.current) setConsents(data.apps);
    } catch (err) {
      console.error("获取每应用授权失败:", err);
    }
  };

  useEffect(() => {
    mountedRef.current = true;
    fetchSettings();
    fetchConsents();
    return () => {
      mountedRef.current = false;
    };
     
  }, []);

  const handleRemoveConsent = async (appKey: string) => {
    try {
      await computerUseApi.removeConsent(appKey);
      await fetchConsents();
      addToast("success", "已撤销该应用授权", "下次操作该应用会重新请求批准。");
    } catch (err) {
      addToast("error", "撤销失败", apiErrorMessage(err));
    }
  };

  const handleClearConsents = async () => {
    try {
      await computerUseApi.clearConsents();
      await fetchConsents();
      addToast("success", "已清空全部应用授权", "后续每个应用都会重新请求批准。");
    } catch (err) {
      addToast("error", "清空失败", apiErrorMessage(err));
    }
  };

  const handleToggle = async (next: boolean) => {
    setToggling(true);
    try {
      const data = await computerUseApi.update({ enabled: next });
      if (mountedRef.current) {
        setEnabled(data.enabled);
        setSystemInputEnabled(data.system_input_enabled);
        setPreviewEnabled(data.preview_enabled);
      }
      addToast(
        "success",
        next ? "已启用屏幕控制" : "已禁用屏幕控制",
        next ? "Agent 现在可以操控桌面应用。" : "Agent 将无法再操控桌面。"
      );
    } catch (err) {
      addToast("error", "设置失败", String(err));
    } finally {
      setToggling(false);
    }
  };

  const handleSystemInputToggle = async (next: boolean) => {
    setToggling(true);
    try {
      const data = await computerUseApi.update({ system_input_enabled: next });
      if (mountedRef.current) {
        setEnabled(data.enabled);
        setSystemInputEnabled(data.system_input_enabled);
        setPreviewEnabled(data.preview_enabled);
      }
      addToast(
        "success",
        next ? "已允许系统键鼠输入" : "已关闭系统键鼠输入",
        next ? "Agent 可直接注入真实鼠标键盘事件。" : "Agent 将改走语义通道（UiAction），不抢占焦点。"
      );
    } catch (err) {
      addToast("error", "设置失败", String(err));
    } finally {
      setToggling(false);
    }
  };

  const handlePreviewToggle = async (next: boolean) => {
    setToggling(true);
    try {
      const data = await computerUseApi.update({ preview_enabled: next });
      if (mountedRef.current) {
        setEnabled(data.enabled);
        setSystemInputEnabled(data.system_input_enabled);
        setPreviewEnabled(data.preview_enabled);
      }
      addToast(
        "success",
        next ? "已开启订阅窗口预览" : "已关闭订阅窗口预览",
        next
          ? "Agent 操作订阅窗口时，悬浮窗实时投喂截图画面。"
          : "悬浮窗将不再显示订阅窗口的实时画面。"
      );
    } catch (err) {
      addToast("error", "设置失败", apiErrorMessage(err));
    } finally {
      setToggling(false);
    }
  };

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="animate-spin text-[var(--color-accent)]" size={28} />
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">屏幕控制</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              让 Agent 通过截图与键鼠操作控制真实桌面，完成自动化任务。
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 总开关 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Monitor size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">Computer Use</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">桌面自动化能力总开关</p>
              </div>
            </div>

            <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
              <div>
                <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                  {enabled ? "已启用" : "已禁用"}
                </div>
                <p className="text-xs text-[var(--color-text-tertiary)]">
                  {enabled
                    ? "Agent 可执行截图、鼠标与键盘操作来控制桌面应用。"
                    : "默认关闭。开启后 Agent 才能操控桌面。"}
                </p>
              </div>
              <button
                onClick={() => handleToggle(!enabled)}
                disabled={toggling}
                aria-label="桌面自动化能力总开关"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                  enabled ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-settings-soft)] border border-[var(--color-border-default)]"
                }`}
                aria-pressed={enabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    enabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>
          </section>

          {/* macOS 权限检测与授权引导（ADR-008 D10） */}
          <MacPermissionSettings />

          {/* 系统输入开关 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Keyboard size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">系统键鼠输入</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">允许 Agent 注入真实鼠标/键盘事件</p>
              </div>
            </div>

            <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
              <div>
                <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                  {systemInputEnabled ? "已允许" : "已关闭"}
                </div>
                <p className="text-xs text-[var(--color-text-tertiary)]">
                  {systemInputEnabled
                    ? "Agent 可模拟鼠标点击与键盘输入，会抢占当前焦点。"
                    : "默认关闭。Agent 只能走语义通道（UiAction）操作界面元素，截图不受影响。"}
                </p>
              </div>
              <button
                onClick={() => handleSystemInputToggle(!systemInputEnabled)}
                disabled={toggling || !enabled}
                aria-label="系统键鼠输入开关"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                  systemInputEnabled ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-settings-soft)] border border-[var(--color-border-default)]"
                }`}
                aria-pressed={systemInputEnabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    systemInputEnabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>

            {enabled && !systemInputEnabled && (
              <p className="mt-4 rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2 text-xs text-[var(--color-text-tertiary)]">
                当前仅启用截图与语义化操作（UiSnapshot / UiAction）。若目标应用不支持无障碍语义（自绘界面、游戏、远程桌面），需开启系统键鼠输入。
              </p>
            )}
          </section>

          {/* 订阅窗口预览（ADR-015） */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <PictureInPicture2 size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">订阅窗口预览</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">悬浮窗实时投喂 Agent 正在操作的窗口画面</p>
              </div>
            </div>

            <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
              <div>
                <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                  {previewEnabled ? "已开启" : "已关闭"}
                </div>
                <p className="text-xs text-[var(--color-text-tertiary)]">
                  {previewEnabled
                    ? "Agent 操作订阅窗口期间，右上角悬浮窗显示该窗口实时画面（帧不落盘）。"
                    : "默认开启。关闭后悬浮窗不再投喂订阅窗口画面，截图能力不受影响。"}
                </p>
              </div>
              <button
                onClick={() => handlePreviewToggle(!previewEnabled)}
                disabled={toggling || !enabled}
                aria-label="订阅窗口预览开关"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                  previewEnabled ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-settings-soft)] border border-[var(--color-border-default)]"
                }`}
                aria-pressed={previewEnabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    previewEnabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>

            {enabled && !previewEnabled && (
              <p className="mt-4 rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2 text-xs text-[var(--color-text-tertiary)]">
                关闭后无法直观确认 Agent 对窗口的操作内容，建议仅在隐私敏感场景关闭。
              </p>
            )}
          </section>

          {/* 每应用授权（ADR-003） */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center justify-between border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex items-center gap-3">
                <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                  <ShieldCheck size={16} />
                </div>
                <div>
                  <h4 className="text-base font-semibold text-[var(--color-text-primary)]">每应用权限</h4>
                  <p className="text-xs text-[var(--color-text-secondary)]">
                    已记住「允许 / 拒绝」的应用；撤销后该应用会重新请求批准。
                  </p>
                </div>
              </div>
              {consents.length > 0 && (
                <button
                  onClick={handleClearConsents}
                  className="text-xs text-[var(--color-text-tertiary)] hover:text-[var(--color-danger)]"
                >
                  全部清空
                </button>
              )}
            </div>

            {consents.length === 0 ? (
              <p className="text-xs text-[var(--color-text-tertiary)]">
                暂无记录。Agent 首次操作某个应用时会向你请求批准，选择「总是允许此应用」后会出现在这里。
              </p>
            ) : (
              <ul className="space-y-2">
                {consents.map((entry) => (
                  <li
                    key={entry.app_key}
                    className="flex items-center justify-between gap-3 surface-inset-row"
                  >
                    <div className="min-w-0">
                      <div className="truncate text-sm font-medium text-[var(--color-text-primary)]">
                        {entry.app_id || entry.app_key}
                      </div>
                      <div className="mt-0.5 truncate text-xs text-[var(--color-text-tertiary)]">
                        {entry.exe_path || entry.app_key}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <span
                        className={`rounded px-2 py-0.5 text-xs ${
                          entry.decision === "allow"
                            ? "bg-[var(--color-success)]/10 text-[var(--color-success)]"
                            : "bg-[var(--color-danger)]/10 text-[var(--color-danger)]"
                        }`}
                      >
                        {entry.decision === "allow" ? "允许" : "拒绝"}
                      </span>
                      <span className="text-xs text-[var(--color-text-tertiary)]">
                        {entry.scope === "always" ? "永久" : "本次会话"}
                      </span>
                      <button
                        onClick={() => handleRemoveConsent(entry.app_key)}
                        aria-label={`撤销 ${entry.app_id || entry.app_key} 的授权`}
                        className="text-[var(--color-text-tertiary)] hover:text-[var(--color-danger)]"
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* 能力列表 */}
          <section className="surface-panel surface-border-default">
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">支持的能力</h4>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              {CAPABILITIES.map((cap) => (
                <div
                  key={cap.title}
                  className="flex items-start gap-3 surface-inset-row"
                >
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                    <cap.icon size={15} />
                  </div>
                  <div>
                    <div className="text-sm font-semibold text-[var(--color-text-primary)]">{cap.title}</div>
                    <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{cap.desc}</p>
                  </div>
                </div>
              ))}
            </div>
          </section>

          {/* 安全提示 */}
          <section className="rounded-lg border border-[var(--color-warning)]/20 bg-[var(--color-warning)]/5 p-5">
            <div className="flex items-start gap-3">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md bg-[var(--color-warning)]/10 text-[var(--color-warning)]">
                <Shield size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">安全提示</h4>
                <ul className="mt-2 space-y-1.5 text-xs leading-relaxed text-[var(--color-text-secondary)]">
                  <li>· 屏幕控制会真实操作系统桌面，请仅在可信环境中使用。</li>
                  <li>· 复杂自动化任务由专用子智能体分步执行，并实时汇报进度。</li>
                </ul>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
