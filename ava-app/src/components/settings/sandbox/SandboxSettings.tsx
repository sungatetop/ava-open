import { useEffect, useState } from "react";
import { ShieldHalf, Save, Loader2, Globe, WifiOff, Filter, X } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { settingsApi } from "../../../api/settings";
import type { SandboxNetworkMode } from "../../../types/config";

/** 网络隔离模式选项（对齐后端 sandbox 分节校验）。 */
const MODE_OPTIONS: { mode: SandboxNetworkMode; label: string; icon: typeof Globe; enabled: boolean; description: string }[] = [
  {
    mode: "none",
    label: "无隔离",
    icon: Globe,
    enabled: true,
    description: "默认。沙箱内命令可正常访问网络。",
  },
  {
    mode: "isolated",
    label: "禁网",
    icon: WifiOff,
    enabled: true,
    description: "沙箱内命令完全断网（Windows 经 WFP 会话级防火墙规则实施，需管理员权限）。",
  },
  {
    mode: "restricted",
    label: "域名白名单",
    icon: Filter,
    enabled: true,
    description: "仅放行白名单域名，其余流量经本地代理拦截（Windows 需管理员权限）。",
  },
];

/** 沙箱隔离：沙箱内命令的网络访问策略（对接 /v1/settings sandbox 分节）。 */
export function SandboxSettings() {
  const { addToast } = useToastStore();
  const [mode, setMode] = useState<SandboxNetworkMode>("none");
  const [domains, setDomains] = useState<string[]>([]);
  const [domainInput, setDomainInput] = useState("");
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const section = (raw as Record<string, unknown>).sandbox as
          | { network_mode?: unknown; blocked_domains?: unknown }
          | undefined;
        const v = section?.network_mode;
        if (typeof v === "string" && MODE_OPTIONS.some((m) => m.mode === v)) {
          setMode(v as SandboxNetworkMode);
        }
        if (Array.isArray(section?.blocked_domains)) {
          setDomains((section!.blocked_domains as unknown[]).filter((d): d is string => typeof d === "string"));
        }
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleSave = async () => {
    setSaving(true);
    try {
      await settingsApi.updateSection("sandbox", { network_mode: mode, blocked_domains: domains });
      addToast("success", "已保存", "沙箱网络隔离策略已更新。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  const addDomain = () => {
    const d = domainInput.trim().toLowerCase();
    if (!d) return;
    if (domains.includes(d)) {
      setDomainInput("");
      return;
    }
    setDomains([...domains, d]);
    setDomainInput("");
  };

  const removeDomain = (d: string) => {
    setDomains(domains.filter((x) => x !== d));
  };

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <ShieldHalf size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">沙箱隔离</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              沙箱内命令的网络访问策略
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {loading ? (
            <div className="surface-panel surface-border-default text-center text-[var(--color-text-tertiary)]">
              加载中…
            </div>
          ) : (
            <>
              <section className="surface-panel surface-border-default">
                <h4 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">网络隔离</h4>
                <p className="mb-3 text-xs text-[var(--color-text-tertiary)]">
                  对沙箱内执行的命令生效；隔离经平台防火墙实施，不依赖命令自觉。
                </p>
                <div className="grid grid-cols-3 gap-2">
                  {MODE_OPTIONS.map((m) => {
                    const Icon = m.icon;
                    const active = mode === m.mode;
                    return (
                      <button
                        key={m.mode}
                        onClick={() => m.enabled && setMode(m.mode)}
                        disabled={!m.enabled}
                        className={`flex flex-col gap-1 rounded-md border px-3 py-2.5 text-left text-sm transition-colors ${
                          active
                            ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "border-[var(--color-border-default)] text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] disabled:cursor-not-allowed disabled:opacity-50"
                        }`}
                      >
                        <span className="flex items-center gap-2 font-semibold">
                          <Icon size={14} />
                          {m.label}
                          {m.mode === "none" && (
                            <span className="text-xs font-normal text-[var(--color-text-tertiary)]">（默认）</span>
                          )}
                        </span>
                        <span className="text-xs font-normal text-[var(--color-text-tertiary)]">{m.description}</span>
                      </button>
                    );
                  })}
                </div>
              </section>

              {mode === "restricted" && (
                <section className="surface-panel surface-border-default">
                  <h4 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">域名黑名单</h4>
                  <p className="mb-3 text-xs text-[var(--color-text-tertiary)]">
                    这些域名被沙箱内命令禁止访问；支持 <code className="rounded bg-[var(--color-bg-hover)] px-1">*.example.com</code>{" "}
                    子域通配。未列入黑名单的域名正常访问。保存后下次沙箱命令生效。
                  </p>
                  <div className="flex gap-2">
                    <input
                      value={domainInput}
                      onChange={(e) => setDomainInput(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          addDomain();
                        }
                      }}
                      placeholder="example.com"
                      className="min-w-0 flex-1 field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                    />
                    <button
                      onClick={addDomain}
                      className="shrink-0 rounded-md border border-[var(--color-border-default)] px-3 py-2 text-sm text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                    >
                      添加
                    </button>
                  </div>
                  {domains.length > 0 && (
                    <ul className="mt-3 space-y-1.5">
                      {domains.map((d) => (
                        <li
                          key={d}
                          className="flex items-center justify-between rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings)] px-3 py-2 text-sm text-[var(--color-text-primary)]"
                        >
                          <span className="break-all">{d}</span>
                          <button
                            onClick={() => removeDomain(d)}
                            className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                            aria-label={`移除 ${d}`}
                          >
                            <X size={14} />
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>
              )}
            </>
          )}

          <div className="flex justify-end">
            <button
              onClick={handleSave}
              disabled={saving || loading}
              className="inline-flex min-w-[120px] items-center justify-center gap-2 rounded-md bg-[var(--color-accent)] px-4 py-2.5 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
            >
              {saving ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}
              保存
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
