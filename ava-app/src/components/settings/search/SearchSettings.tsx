import { useCallback, useEffect, useRef, useState } from "react";
import { Globe, Loader2, KeyRound } from "lucide-react";
import { secretsApi } from "../../../api/secrets";
import { useToastStore } from "../../../store/toastStore";

/** 搜索工具引擎信息：密钥 key 前缀 + 展示名 + 是否强制需要密钥。 */
interface SearchEngine {
  id: string;
  label: string;
  description: string;
  /** SecretStore 中对应 key（`search:{engine}`）。 */
  secretKey: string;
  /** 是否必须配置密钥才能使用。 */
  requiresKey: boolean;
  /** 对应的环境变量（兜底），仅作提示。 */
  env: string;
  /** 配置值类型：`key`（密码框）或 `url`（明文地址框）。 */
  kind: "key" | "url";
  /** 输入框占位文案。 */
  placeholder: string;
  /** 字段标签。 */
  fieldLabel: string;
}

const ENGINES: SearchEngine[] = [
  { id: "bing", label: "Bing", description: "Bing 官方搜索 API", secretKey: "search:bing", requiresKey: true, env: "BING_SEARCH_API_KEY", kind: "key", placeholder: "请输入 API Key", fieldLabel: "API Key" },
  { id: "brave", label: "Brave", description: "Brave 搜索 API", secretKey: "search:brave", requiresKey: true, env: "BRAVE_SEARCH_API_KEY", kind: "key", placeholder: "请输入 API Key", fieldLabel: "API Key" },
  { id: "tavily", label: "Tavily", description: "Tavily 搜索 API", secretKey: "search:tavily", requiresKey: true, env: "TAVILY_API_KEY", kind: "key", placeholder: "请输入 API Key", fieldLabel: "API Key" },
  { id: "searxng", label: "SearXNG", description: "自建 SearXNG 实例（需配置实例地址）", secretKey: "search:searxng_instance", requiresKey: false, env: "SEARXNG_INSTANCE", kind: "url", placeholder: "如 https://searx.example.com", fieldLabel: "实例地址" },
  { id: "duckduckgo", label: "DuckDuckGo", description: "DuckDuckGo（无需密钥）", secretKey: "", requiresKey: false, env: "", kind: "key", placeholder: "", fieldLabel: "" },
];

/** 搜索工具 API Key 设置：配置 Bing / Brave / Tavily / SearXNG 等搜索引擎的密钥。 */
export function SearchSettings() {
  const { addToast } = useToastStore();
  const [configured, setConfigured] = useState<Record<string, boolean>>({});
  const [values, setValues] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<Record<string, string>>({});
  const mountedRef = useRef(true);

  const load = useCallback(async () => {
    try {
      const res = await secretsApi.list();
      if (!mountedRef.current) return;
      const has: Record<string, boolean> = {};
      for (const k of res.keys) {
        if (k.startsWith("search:")) has[k] = true;
      }
      setConfigured(has);
    } catch (err) {
      addToast("error", "加载失败", String(err));
    }
  }, [addToast]);

  useEffect(() => {
    mountedRef.current = true;
    load();
    return () => {
      mountedRef.current = false;
    };
  }, [load]);

  const setBusyKey = (key: string, val: string) => setBusy((p) => ({ ...p, [key]: val }));

  const handleSave = async (engine: SearchEngine) => {
    const v = (values[engine.id] || "").trim();
    if (!v) {
      addToast("warning", "请输入配置", `${engine.label} 的${engine.kind === "url" ? "实例地址" : "密钥"}不能为空。`);
      return;
    }
    setBusyKey(engine.id, "save");
    try {
      await secretsApi.set(engine.secretKey, v);
      addToast("success", "已保存", `${engine.label} 配置已保存。`);
      setValues((p) => ({ ...p, [engine.id]: "" }));
      load();
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setBusyKey(engine.id, "");
    }
  };

  const handleRemove = async (engine: SearchEngine) => {
    setBusyKey(engine.id, "remove");
    try {
      await secretsApi.del(engine.secretKey);
      addToast("success", "已清除", `${engine.label} 密钥已清除。`);
      load();
    } catch (err) {
      addToast("error", "清除失败", String(err));
    } finally {
      setBusyKey(engine.id, "");
    }
  };

  return (
    <div className="h-full flex flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">搜索工具</h2>
        <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
          配置联网搜索工具的 API Key 与自建实例地址。
        </p>
      </div>

      <div className="flex-1 overflow-y-auto p-6 custom-scrollbar">
        <div className="mx-auto max-w-4xl space-y-5">
          <div className="grid grid-cols-1 gap-4">
            {ENGINES.map((engine) => {
              if (!engine.secretKey) return null;
              const isConfigured = !!configured[engine.secretKey];
              const busyKey = busy[engine.id] || "";
              return (
                <div
                  key={engine.id}
                  className="surface-panel surface-border-default"
                >
                  <div className="flex items-center gap-2">
                    <Globe size={16} className="text-[var(--color-accent)]" />
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
                        {engine.label}
                        <span
                          className={
                            isConfigured
                              ? "rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-1.5 py-0.5 text-xs font-medium text-[var(--color-text-secondary)]"
                              : "dropzone px-1.5 py-0.5 text-xs font-medium text-[var(--color-text-tertiary)]"
                          }
                        >
                          {isConfigured ? "已配置" : engine.requiresKey ? "未配置" : "可选"}
                        </span>
                      </div>
                      <div className="text-xs text-[var(--color-text-tertiary)]">
                        {engine.description}
                        {engine.env && <span className="ml-1 opacity-70">（环境变量 {engine.env}）</span>}
                      </div>
                    </div>
                  </div>

                  <div className="mt-3 flex items-center gap-2">
                    <span className="flex w-20 shrink-0 items-center gap-1 text-xs text-[var(--color-text-tertiary)]">
                      <KeyRound size={14} className="shrink-0" />
                      {engine.fieldLabel}
                    </span>
                    <input
                      type={engine.kind === "url" ? "text" : "password"}
                      value={values[engine.id] || ""}
                      onChange={(e) => setValues((p) => ({ ...p, [engine.id]: e.target.value }))}
                      placeholder={isConfigured ? "已配置，输入新值以覆盖" : engine.placeholder}
                      className="h-9 flex-1 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                    />
                    <button
                      onClick={() => handleSave(engine)}
                      disabled={busyKey === "save"}
                      className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                    >
                      {busyKey === "save" ? <Loader2 size={14} className="animate-spin" /> : null}
                      保存
                    </button>
                    {isConfigured && (
                      <button
                        onClick={() => handleRemove(engine)}
                        disabled={busyKey === "remove"}
                        className="rounded-md border border-[var(--color-error)]/20 bg-[var(--color-error-subtle)] px-3 py-2 text-sm text-[var(--color-error)] transition-colors hover:bg-[var(--color-error-muted)] disabled:opacity-50"
                      >
                        {busyKey === "remove" ? <Loader2 size={14} className="animate-spin" /> : "清除"}
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>

          <p className="text-xs text-[var(--color-text-tertiary)]">
            提示：Bing / Brave / Tavily 密钥也可通过环境变量注入（BING_SEARCH_API_KEY / BRAVE_SEARCH_API_KEY / TAVILY_API_KEY）；
            SearXNG 需配置自建实例地址，DuckDuckGo 搜索无需配置任何密钥。
          </p>
        </div>
      </div>
    </div>
  );
}
