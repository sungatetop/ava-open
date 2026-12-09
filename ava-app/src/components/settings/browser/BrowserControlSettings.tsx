import { useEffect, useRef, useState } from "react";
import {
  RefreshCw,
  Wifi,
  WifiOff,
  Chrome,
  Globe,
  Download,
  Shield,
  Cable,
  Info,
  Loader2,
  CheckCircle2,
  AlertCircle,
} from "lucide-react";
import {
  browserApi,
  BrowserDaemonStatus,
  BrowserInstallResult,
  DetectedBrowser,
} from "../../../api/browser";
import { settingsApi } from "../../../api/settings";
import { useToastStore } from "../../../store/toastStore";
import { useCopyFeedback } from "../../../hooks/useCopyFeedback";
import { Tooltip } from "../../common/Tooltip";

const DEFAULT_STATUS: BrowserDaemonStatus = {
  running: false,
  pid: null,
  port: 19826,
  extension_connected: false,
  extension_version: null,
  enabled: true,
};

/** 就绪检查单项。 */
function ReadinessCheck({ label, passed, hint }: { label: string; passed: boolean; hint?: string }) {
  return (
    <div className="flex items-center gap-2.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2">
      {passed ? (
        <CheckCircle2 size={14} className="shrink-0 text-[var(--color-success)]" />
      ) : (
        <AlertCircle size={14} className="shrink-0 text-[var(--color-text-quaternary)]" />
      )}
      <span className={`text-sm font-medium ${passed ? "text-[var(--color-text-primary)]" : "text-[var(--color-text-tertiary)]"}`}>
        {label}
        {!passed && hint && <span className="ml-1.5 text-xs text-[var(--color-text-quaternary)]">({hint})</span>}
      </span>
    </div>
  );
}

/** 开关行（对齐 SquareSettings 的 ToggleRow 模式）。 */
function ToggleRow({
  title,
  description,
  checked,
  onChange,
}: {
  title: string;
  description: string;
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-1">
      <div>
        <div className="text-sm font-semibold text-[var(--color-text-primary)]">{title}</div>
        <div className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{description}</div>
      </div>
      <button
        role="switch"
        aria-checked={checked}
        aria-label={title}
        onClick={() => onChange(!checked)}
        className={`relative inline-flex h-7 w-12 shrink-0 rounded-full transition-colors ${
          checked
            ? "bg-[var(--color-accent)]"
            : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
        }`}
      >
        <span
          className={`absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-all ${
            checked ? "translate-x-6" : "translate-x-0.5"
          }`}
        />
      </button>
    </div>
  );
}

export function BrowserControlSettings() {
  const { addToast } = useToastStore();
  const [daemon, setDaemon] = useState<BrowserDaemonStatus>(DEFAULT_STATUS);
  const [loading, setLoading] = useState(true);
  const [toggling, setToggling] = useState(false);
  const [browsers, setBrowsers] = useState<DetectedBrowser[]>([]);
  const [installing, setInstalling] = useState<string | null>(null);
  const [guideBrowser, setGuideBrowser] = useState<DetectedBrowser | null>(null);
  const [installResult, setInstallResult] = useState<BrowserInstallResult | null>(null);
  const { copied, copyText } = useCopyFeedback();
  const mountedRef = useRef(true);

  const fetchStatus = async () => {
    try {
      const data = await browserApi.status();
      if (mountedRef.current) setDaemon(data);
    } catch (err) {
      console.error("获取浏览器控制状态失败:", err);
    } finally {
      if (mountedRef.current) setLoading(false);
    }
  };

  const fetchBrowsers = async () => {
    try {
      const data = await browserApi.browsers();
      if (mountedRef.current) setBrowsers(data.browsers);
    } catch (err) {
      console.error("检测浏览器失败:", err);
    }
  };

  useEffect(() => {
    mountedRef.current = true;
    fetchStatus();
    fetchBrowsers();
    const interval = setInterval(() => {
      if (document.visibilityState === "visible") fetchStatus();
    }, 5000);
    return () => {
      mountedRef.current = false;
      clearInterval(interval);
    };
     
  }, []);

  const handleToggle = async (enabled: boolean) => {
    setToggling(true);
    try {
      // 开关仅门禁 Agent 调用（daemon 生命周期与之解耦，始终随服务运行）。
      await settingsApi.updateSection("browser", { enabled });
      if (enabled) {
        addToast("success", "已开启", "Agent 现在可以调用浏览器控制工具。");
      } else {
        addToast("success", "已关闭", "Agent 将无法调用浏览器控制工具。");
      }
      await fetchStatus();
    } catch (err) {
      addToast("error", "设置失败", String(err));
      await fetchStatus();
    } finally {
      setToggling(false);
    }
  };

  /** 一键安装：安装包 → 复制路径 → 打开该浏览器扩展管理页，并展示加载指引。 */
  const handleInstall = async (browser: DetectedBrowser) => {
    setInstalling(browser.id);
    try {
      const pkg = await browserApi.installPackage();
      if (pkg.ok === false) {
        addToast("error", "安装失败", pkg.error || "未知错误");
        return;
      }
      const copiedOk = await copyText(pkg.path);
      const open = await browserApi.openExtensionsPage(browser.id);
      if (open.ok === false) {
        addToast("error", "打开浏览器失败", open.error || "未知错误");
      }
      setInstallResult(pkg);
      setGuideBrowser(browser);
      addToast(
        "success",
        "扩展包已就绪",
        copiedOk
          ? `安装路径已复制，请在已打开的 ${browser.name} 扩展页完成加载。`
          : "请在指引中手动复制安装路径。",
      );
      // 给扩展一点连接时间后刷新状态
      setTimeout(() => {
        if (mountedRef.current) fetchStatus();
      }, 8000);
    } catch (err) {
      addToast("error", "安装失败", String(err));
    } finally {
      setInstalling(null);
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
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">浏览器控制</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              开启后守护进程随 Ava 服务自动启动，Agent 经浏览器扩展操控真实浏览器。
            </p>
          </div>
          <Tooltip content="刷新状态" side="top">
            <button
              onClick={fetchStatus}
              aria-label="刷新状态"
              className="rounded-md p-2 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
            >
              <RefreshCw size={16} />
            </button>
          </Tooltip>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 服务控制 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Cable size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">浏览器控制服务</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">通过守护进程与浏览器扩展通信</p>
              </div>
            </div>

            <div className="space-y-4">
              {/* 功能开关：仅门禁 Agent 是否可调用浏览器控制工具（daemon 生命周期与其无关） */}
              <ToggleRow
                title="允许 Agent 使用浏览器控制"
                description={
                  toggling
                    ? "正在应用设置…"
                    : "开启后 Agent 可调用浏览器控制工具操控浏览器；关闭后仅禁用 Agent 调用，守护进程仍随 Ava 服务运行。"
                }
                checked={daemon.enabled}
                onChange={handleToggle}
              />

              <div className="flex flex-col gap-4 border-t border-[var(--color-border-subtle)] pt-4 md:flex-row md:items-center md:justify-between">
                <div className="flex items-center gap-4">
                  <div className={`flex h-11 w-11 shrink-0 items-center justify-center rounded-md border transition-colors ${
                    daemon.running
                      ? "bg-[var(--color-success-subtle)] text-[var(--color-success)] border-[var(--color-success)]/20"
                      : "bg-[var(--color-bg-settings-soft)] text-[var(--color-text-quaternary)] border-[var(--color-border-subtle)]"
                  }`}>
                    {daemon.running ? <Wifi size={20} /> : <WifiOff size={20} />}
                  </div>
                  <div>
                    <div className="mb-1.5 flex items-center gap-2">
                      <h4 className="text-base font-semibold text-[var(--color-text-primary)]">守护进程</h4>
                      <span className={`flex items-center gap-1 rounded-full border px-2 py-0.5 text-xs font-semibold ${
                        daemon.running
                          ? "text-[var(--color-success)] border-[var(--color-success)]/20 bg-[var(--color-success)]/5"
                          : "text-[var(--color-text-quaternary)] border-[var(--color-border-default)]"
                      }`}>
                        <span className={`inline-block h-1.5 w-1.5 rounded-full ${daemon.running ? "bg-[var(--color-success)]" : "bg-[var(--color-text-quaternary)]"}`} />
                        {daemon.running ? "运行中" : "已停止"}
                      </span>
                    </div>
                    <p className="text-sm text-[var(--color-text-secondary)]">
                      {daemon.running
                        ? `PID: ${daemon.pid ?? "-"} · 端口: ${daemon.port}`
                        : "未运行，将随 Ava 服务自动启动或在工具调用时重拉"}
                    </p>
                  </div>
                  {toggling && <Loader2 size={16} className="animate-spin text-[var(--color-text-tertiary)]" />}
                </div>
              </div>

              {daemon.running && (
                <div className="grid grid-cols-1 gap-3 border-t border-[var(--color-border-subtle)] pt-4 md:grid-cols-3">
                  <div className="flex items-center gap-3 surface-inset-row">
                    <Wifi size={14} className="text-[var(--color-text-tertiary)]" />
                    <div>
                      <div className="text-xs text-[var(--color-text-tertiary)]">监听端口</div>
                      <div className="text-sm font-semibold text-[var(--color-text-primary)]">{daemon.port}</div>
                    </div>
                  </div>
                  <div className="flex items-center gap-3 surface-inset-row">
                    <div className={daemon.extension_connected ? "text-[var(--color-success)]" : "text-[var(--color-text-tertiary)]"}>
                      {daemon.extension_connected ? <CheckCircle2 size={14} /> : <AlertCircle size={14} />}
                    </div>
                    <div>
                      <div className="text-xs text-[var(--color-text-tertiary)]">扩展连接</div>
                      <div className={`text-sm font-semibold ${daemon.extension_connected ? "text-[var(--color-success)]" : "text-[var(--color-text-secondary)]"}`}>
                        {daemon.extension_connected ? "已连接" : "未连接"}
                      </div>
                    </div>
                  </div>
                  <div className="flex items-center gap-3 surface-inset-row">
                    <Shield size={14} className="text-[var(--color-text-tertiary)]" />
                    <div>
                      <div className="text-xs text-[var(--color-text-tertiary)]">扩展版本</div>
                      <div className="text-sm font-semibold text-[var(--color-text-primary)]">{daemon.extension_version ?? "-"}</div>
                    </div>
                  </div>
                </div>
              )}
            </div>
          </section>

          {/* 就绪检查 */}
          <section className="surface-panel surface-border-default">
            <h5 className="mb-3 text-xs font-semibold text-[var(--color-text-tertiary)] tracking-wide">就绪检查</h5>
            <div className="grid grid-cols-1 gap-2 md:grid-cols-3">
              <ReadinessCheck label="Agent 调用已允许" passed={daemon.enabled} hint="开启上方开关" />
              <ReadinessCheck label="守护进程已运行" passed={daemon.running} hint="随 Ava 服务自动启动" />
              <ReadinessCheck label="扩展已连接" passed={daemon.extension_connected} hint="打开已安装扩展的浏览器" />
            </div>
            {daemon.running && !daemon.extension_connected && (
              <div className="mt-3 flex items-start gap-2 rounded-md border border-[var(--color-warning)]/20 bg-[var(--color-warning-subtle)] p-3">
                <AlertCircle size={14} className="mt-0.5 shrink-0 text-[var(--color-warning)]" />
                <p className="text-xs leading-relaxed text-[var(--color-text-secondary)]">
                  守护进程已运行，但扩展未连接。请打开已安装 Ava 浏览器控制扩展的浏览器，确认扩展已启用。
                </p>
              </div>
            )}
          </section>

          {/* 扩展安装 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Chrome size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">扩展安装</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">检测本机浏览器，一键准备扩展包并直达扩展管理页</p>
              </div>
            </div>

            <div className="space-y-3">
              {browsers.map((browser) => (
                <div key={browser.id} className="flex items-center justify-between gap-4 surface-inset-row">
                  <div className="flex min-w-0 items-center gap-3">
                    <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] text-[var(--color-text-secondary)]">
                      {browser.id === "chrome" ? <Chrome size={16} /> : <Globe size={16} />}
                    </div>
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-semibold text-[var(--color-text-primary)]">{browser.name}</span>
                        <span className={`rounded-full border px-2 py-0.5 text-xs font-medium ${
                          browser.detected
                            ? "border-[var(--color-success)]/20 bg-[var(--color-success)]/5 text-[var(--color-success)]"
                            : "border-[var(--color-border-default)] text-[var(--color-text-quaternary)]"
                        }`}>
                          {browser.detected ? "已检测到" : "未检测到"}
                        </span>
                      </div>
                      {browser.detected && browser.exe && (
                        <Tooltip content={browser.exe} variant="multiline" side="top" wrapperClassName="mt-0.5 block max-w-md">
                          <div className="truncate text-xs text-[var(--color-text-tertiary)]">{browser.exe}</div>
                        </Tooltip>
                      )}
                    </div>
                  </div>
                  <button
                    onClick={() => handleInstall(browser)}
                    disabled={installing !== null || !browser.detected}
                    className="inline-flex shrink-0 items-center justify-center gap-2 rounded-md bg-[var(--color-accent)] px-3.5 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {installing === browser.id ? <Loader2 size={14} className="animate-spin" /> : <Download size={14} />}
                    安装扩展
                  </button>
                </div>
              ))}
              {browsers.length === 0 && (
                <p className="py-2 text-center text-sm text-[var(--color-text-tertiary)]">正在检测本机浏览器…</p>
              )}
            </div>

            {guideBrowser && installResult && (
              <div className="mt-4 rounded-md border border-[var(--color-info)]/15 bg-[var(--color-info-subtle)] p-4">
                <h5 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">
                  在 {guideBrowser.name} 中完成加载（v{installResult.version}）
                </h5>
                <ol className="list-inside list-decimal space-y-2 text-sm text-[var(--color-text-secondary)]">
                  <li>在已打开的扩展管理页，开启右上角「开发者模式」</li>
                  <li>
                    点击「加载已解压的扩展程序」，选择以下路径
                    {copied ? "（已复制到剪贴板，可直接 Ctrl+V）" : null}：
                    <div className="mt-1.5 flex items-center gap-2">
                      <Tooltip content={installResult.path} variant="multiline" side="top" wrapperClassName="min-w-0 flex-1">
                        <code className="block w-full truncate rounded bg-[var(--color-bg-settings-card)] px-2 py-1.5 text-xs font-mono text-[var(--color-text-primary)]">
                          {installResult.path}
                        </code>
                      </Tooltip>
                      <button
                        onClick={() => void copyText(installResult.path)}
                        className="shrink-0 rounded-md border border-[var(--color-border-default)] px-2 py-1 text-xs text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-settings-soft)]"
                      >
                        {copied ? "已复制" : "复制"}
                      </button>
                    </div>
                  </li>
                  <li>确认列表出现「Ava Browser Control」后返回本页查看连接状态</li>
                </ol>
              </div>
            )}
          </section>

          {/* 说明 */}
          <div className="flex items-start gap-4 rounded-lg border border-[var(--color-info)]/15 bg-[var(--color-info-subtle)] p-5">
            <div className="rounded-md border border-[var(--color-info)]/20 bg-[var(--color-bg-settings-card)] p-2.5 text-[var(--color-info)]">
              <Info size={18} />
            </div>
            <div>
              <h4 className="mb-1 text-sm font-semibold text-[var(--color-info)]">关于浏览器控制</h4>
              <p className="text-sm leading-relaxed text-[var(--color-text-secondary)]">
                浏览器控制通过本地守护进程与浏览器扩展建立通信，使 Agent 能够操控真实浏览器。
                所有通信均在本地回环地址（127.0.0.1）上进行，数据不会离开您的设备。
              </p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
