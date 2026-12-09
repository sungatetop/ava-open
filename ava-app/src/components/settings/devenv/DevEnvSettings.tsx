import { useEffect, useState } from "react";
import { Terminal, Save, Loader2, GitBranch, Package, Wrench } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { settingsApi } from "../../../api/settings";

interface DevEnvPreferences {
  nodePath: string;
  pythonPath: string;
  shell: string;
  useBuiltinRuntime: boolean;
}

const DEFAULT_PREFS: DevEnvPreferences = {
  nodePath: "",
  pythonPath: "",
  shell: "powershell",
  useBuiltinRuntime: true,
};

/** 服务端键名（snake_case）→ 前端字段映射。 */
const KEY_MAP: Record<keyof DevEnvPreferences, string> = {
  nodePath: "node_path",
  pythonPath: "python_path",
  shell: "shell",
  useBuiltinRuntime: "use_builtin_runtime",
};

function fromServer(raw: Record<string, unknown>): DevEnvPreferences {
  const prefs = { ...DEFAULT_PREFS };
  for (const k of Object.keys(KEY_MAP) as (keyof DevEnvPreferences)[]) {
    const v = raw[KEY_MAP[k]];
    if (typeof v === "string") (prefs as Record<string, unknown>)[k] = v;
    else if (typeof v === "boolean") (prefs as Record<string, unknown>)[k] = v;
  }
  return prefs;
}

function toServer(prefs: DevEnvPreferences): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(KEY_MAP) as (keyof DevEnvPreferences)[]) {
    out[KEY_MAP[k]] = prefs[k];
  }
  return out;
}

/** 开发环境：Node/Python 内置运行时与 Shell 偏好（对接 /v1/settings 开发环境分节）。 */
export function DevEnvSettings() {
  const { addToast } = useToastStore();
  const [prefs, setPrefs] = useState<DevEnvPreferences>(DEFAULT_PREFS);
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const section = (raw as Record<string, unknown>).devenv as Record<string, unknown> | undefined;
        if (section) setPrefs(fromServer(section));
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const update = <K extends keyof DevEnvPreferences>(key: K, value: DevEnvPreferences[K]) =>
    setPrefs((p) => ({ ...p, [key]: value }));

  const handleSave = async () => {
    setSaving(true);
    try {
      await settingsApi.updateSection("devenv", toServer(prefs));
      addToast("success", "已保存", "开发环境设置已更新。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <Terminal size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">开发环境</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              Node/Python 内置运行时与 Shell 配置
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
                <div className="mb-4 flex items-center justify-between">
                  <div className="flex items-center gap-2">
                    <Package size={16} className="text-[var(--color-text-tertiary)]" />
                    <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">内置运行时</h4>
                  </div>
                  <button
                    role="switch"
                    aria-checked={prefs.useBuiltinRuntime}
                    aria-label="使用内置运行时"
                    onClick={() => update("useBuiltinRuntime", !prefs.useBuiltinRuntime)}
                    className={`relative inline-flex h-7 w-12 shrink-0 rounded-full transition-colors ${
                      prefs.useBuiltinRuntime
                        ? "bg-[var(--color-accent)]"
                        : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                    }`}
                  >
                    <span
                      className={`absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-all ${
                        prefs.useBuiltinRuntime ? "translate-x-6" : "translate-x-0.5"
                      }`}
                    />
                  </button>
                </div>
                <p className="text-xs text-[var(--color-text-tertiary)]">
                  使用应用内置的 Node/Python 运行时执行脚本，无需手动安装。
                </p>
              </section>

              <section className="surface-panel surface-border-default">
                <h4 className="mb-4 text-sm font-semibold text-[var(--color-text-primary)]">自定义路径</h4>
                <div className="space-y-4">
                  <div>
                    <label className="mb-1 flex items-center gap-1.5 text-xs font-medium text-[var(--color-text-tertiary)]">
                      <GitBranch size={13} /> Node.js 可执行路径
                    </label>
                    <input
                      value={prefs.nodePath}
                      onChange={(e) => update("nodePath", e.target.value)}
                      placeholder="例如：C:\\Program Files\\nodejs\\node.exe（留空使用内置）"
                      className="h-9 w-full field px-3 font-mono text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                    />
                  </div>
                  <div>
                    <label className="mb-1 flex items-center gap-1.5 text-xs font-medium text-[var(--color-text-tertiary)]">
                      <Wrench size={13} /> Python 可执行路径
                    </label>
                    <input
                      value={prefs.pythonPath}
                      onChange={(e) => update("pythonPath", e.target.value)}
                      placeholder="例如：C:\\Python312\\python.exe（留空使用内置）"
                      className="h-9 w-full field px-3 font-mono text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-medium text-[var(--color-text-tertiary)]">默认 Shell</label>
                    <select
                      value={prefs.shell}
                      onChange={(e) => update("shell", e.target.value)}
                      className="h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                    >
                      <option value="powershell">PowerShell</option>
                      <option value="cmd">CMD</option>
                      <option value="bash">Bash (Git Bash / WSL)</option>
                    </select>
                  </div>
                </div>
              </section>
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
