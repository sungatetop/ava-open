import { useEffect, useState } from "react";
import { Activity, Save, Loader2, Plus, Trash2 } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { settingsApi } from "../../../api/settings";
import type { TelemetrySettings } from "../../../types/config";
import { Tooltip } from "../../common/Tooltip";

/** 前后端契约：哨兵值，表示「保持既有认证值不变」。 */
const AUTH_MASKED = "__masked__";

const DEFAULT_SECTION: TelemetrySettings = {
  enabled: false,
  otlp_endpoint: "",
  otlp_headers: {},
  sample_ratio: 1.0,
};

interface HeaderRow {
  key: string;
  value: string;
}

/** 遥测导出设置：OTLP 端点、认证、自定义请求头与采样率（兼容 OpenObserve/Langfuse 等任意后端）。 */
export function TelemetrySettings() {
  const { addToast } = useToastStore();
  const [section, setSection] = useState<TelemetrySettings>(DEFAULT_SECTION);
  const [hasAuth, setHasAuth] = useState(false);
  const [authValue, setAuthValue] = useState("");
  const [authModified, setAuthModified] = useState(false);
  const [headerRows, setHeaderRows] = useState<HeaderRow[]>([]);
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const sec = (raw as Record<string, unknown>).telemetry as Partial<TelemetrySettings> | undefined;
        if (sec) {
          setSection({
            enabled: Boolean(sec.enabled),
            otlp_endpoint: sec.otlp_endpoint ?? "",
            otlp_headers: sec.otlp_headers ?? {},
            sample_ratio: typeof sec.sample_ratio === "number" ? sec.sample_ratio : 1.0,
          });
          setHeaderRows(
            Object.entries(sec.otlp_headers ?? {}).map(([key, value]) => ({ key, value: String(value) }))
          );
          setHasAuth(Boolean(sec.has_authorization));
        }
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleSave = async () => {
    setSaving(true);
    try {
      const headers: Record<string, string> = {};
      for (const row of headerRows) {
        const key = row.key.trim();
        if (key) headers[key] = row.value;
      }
      const updated = (await settingsApi.updateSection("telemetry", {
        enabled: section.enabled,
        otlp_endpoint: section.otlp_endpoint.trim(),
        otlp_headers: headers,
        sample_ratio: section.sample_ratio,
        // 未改动时回传哨兵避免误清已存认证值；空串表示清除；非空表示写入。
        authorization: authModified ? authValue : AUTH_MASKED,
      })) as { has_authorization?: boolean };
      setHasAuth(Boolean(updated.has_authorization));
      setAuthModified(false);
      setAuthValue("");
      addToast("success", "已保存", "遥测设置已更新并即时生效。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  const updateRow = (index: number, patch: Partial<HeaderRow>) => {
    setHeaderRows((rows) => rows.map((r, i) => (i === index ? { ...r, ...patch } : r)));
  };

  const inputClass =
    "h-9 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]";

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <Activity size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">遥测导出</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              通过 OTLP/HTTP 将追踪与指标上报到 OpenObserve、Langfuse 等兼容后端（本地或云服务）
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
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  {/* 启用开关 */}
                  <div className="flex items-center gap-3 pb-3">
                    <label className="w-24 shrink-0 text-sm font-medium text-[var(--color-text-primary)]">遥测导出</label>
                    <p className="flex-1 text-xs text-[var(--color-text-tertiary)]">
                      开启后将追踪与指标经 OTLP/HTTP 上报到下方端点
                    </p>
                    <button
                      role="switch"
                      aria-checked={section.enabled}
                      aria-label="启用遥测导出"
                      onClick={() => setSection((s) => ({ ...s, enabled: !s.enabled }))}
                      className={`relative inline-flex h-7 w-12 shrink-0 rounded-full transition-colors ${
                        section.enabled
                          ? "bg-[var(--color-accent)]"
                          : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                      }`}
                    >
                      <span
                        className={`absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-all ${
                          section.enabled ? "translate-x-6" : "translate-x-0.5"
                        }`}
                      />
                    </button>
                  </div>

                  {/* 采样率 */}
                  <div className="flex items-center gap-3 pt-3">
                    <label className="w-24 shrink-0 text-sm font-medium text-[var(--color-text-primary)]">采样率</label>
                    <input
                      type="number"
                      min={0}
                      max={1}
                      step={0.1}
                      value={section.sample_ratio}
                      onChange={(e) => {
                        const n = Number(e.target.value);
                        setSection((s) => ({
                          ...s,
                          sample_ratio: Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : 1,
                        }));
                      }}
                      className={`${inputClass} w-40 shrink-0`}
                    />
                    <p className="flex-1 text-xs text-[var(--color-text-tertiary)]">
                      追踪 span 的采样比例（0–1），1 表示全量上报
                    </p>
                  </div>
                </div>
              </section>

              <section className="surface-panel surface-border-default">
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  {/* OTLP 端点 + 保存 */}
                  <div className="space-y-1.5 pb-3">
                    <div className="flex items-center gap-3">
                      <label className="w-24 shrink-0 text-sm font-medium text-[var(--color-text-primary)]">OTLP 端点</label>
                      <input
                        value={section.otlp_endpoint}
                        onChange={(e) => setSection((s) => ({ ...s, otlp_endpoint: e.target.value }))}
                        placeholder="http://127.0.0.1:5080/api/default"
                        className={`${inputClass} flex-1`}
                      />
                      <button
                        onClick={handleSave}
                        disabled={saving}
                        className="inline-flex h-9 shrink-0 items-center justify-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                      >
                        {saving ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}
                        保存
                      </button>
                    </div>
                    <p className="pl-27 text-xs text-[var(--color-text-tertiary)]">
                      支持任意 OTLP/HTTP 兼容后端（本地部署或云服务，如 OpenObserve、Langfuse）。
                      端点无需带 /v1/traces 后缀，会自动拼接。
                    </p>
                  </div>

                  {/* 认证 */}
                  <div className="space-y-1.5 py-3">
                    <div className="flex items-center gap-3">
                      <div className="flex w-24 shrink-0 items-center gap-1.5">
                        <label className="text-sm font-medium text-[var(--color-text-primary)]">认证</label>
                        <span
                          className={`rounded-full px-1.5 py-0.5 text-xs font-medium ${
                            hasAuth
                              ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                              : "bg-[var(--color-bg-settings-soft)] text-[var(--color-text-tertiary)]"
                          }`}
                        >
                          {hasAuth ? "已配置" : "未配置"}
                        </span>
                      </div>
                      <input
                        type="password"
                        value={authValue}
                        onChange={(e) => {
                          setAuthValue(e.target.value);
                          setAuthModified(true);
                        }}
                        placeholder={hasAuth ? "保持不变，除非输入新值" : "输入认证值"}
                        className={`${inputClass} flex-1`}
                      />
                      {hasAuth && (
                        <button
                          onClick={() => {
                            setAuthValue("");
                            setAuthModified(true);
                          }}
                          className="shrink-0 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-settings-soft)]"
                        >
                          清除认证值
                        </button>
                      )}
                    </div>
                    <p className="pl-27 text-xs text-[var(--color-text-tertiary)]">
                      填写 API Token 即可，后端自动添加 Bearer 前缀；存储于本地密钥文件（不会回显）。
                    </p>
                  </div>

                  {/* 自定义请求头 */}
                  <div className="space-y-1.5 pt-3">
                    <div className="flex items-center gap-3">
                      <label className="w-24 shrink-0 text-sm font-medium text-[var(--color-text-primary)]">自定义请求头</label>
                      {headerRows.length === 0 && (
                        <p className="flex-1 text-xs text-[var(--color-text-tertiary)]">暂无自定义请求头</p>
                      )}
                      <button
                        onClick={() => setHeaderRows((rows) => [...rows, { key: "", value: "" }])}
                        className={`inline-flex shrink-0 items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] ${
                          headerRows.length > 0 ? "ml-auto" : ""
                        }`}
                      >
                        <Plus size={14} />
                        添加请求头
                      </button>
                    </div>
                    {headerRows.length > 0 && (
                      <div className="space-y-2 pl-27">
                        {headerRows.map((row, i) => (
                          <div key={i} className="flex items-center gap-2">
                            <input
                              value={row.key}
                              onChange={(e) => updateRow(i, { key: e.target.value })}
                              placeholder="头名称"
                              className={`${inputClass} flex-1`}
                            />
                            <input
                              value={row.value}
                              onChange={(e) => updateRow(i, { value: e.target.value })}
                              placeholder="值"
                              className={`${inputClass} flex-1`}
                            />
                            <Tooltip content="删除" side="top">
                              <button
                                onClick={() => setHeaderRows((rows) => rows.filter((_, idx) => idx !== i))}
                                aria-label="删除"
                                className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-[var(--color-border-default)] text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-settings-soft)]"
                              >
                                <Trash2 size={14} />
                              </button>
                            </Tooltip>
                          </div>
                        ))}
                      </div>
                    )}
                    <p className="pl-27 text-xs text-[var(--color-text-tertiary)]">
                      host、content-length、content-type、user-agent、authorization 为保留头，不可在此设置。
                    </p>
                  </div>
                </div>
              </section>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
