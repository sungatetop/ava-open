import { useEffect, useState } from "react";
import { Shield, Save, Loader2, Terminal, FileCode2, FolderOpen, ShieldCheck, ShieldAlert, SlidersHorizontal, ListChecks, Sparkles } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { settingsApi } from "../../../api/settings";
import { RuleEditor } from "./RuleEditor";
import type { ApprovalTier } from "../../../types/config";

interface PermissionPreferences {
  /** 命令执行是否需要审批 */
  requireCommandApproval: boolean;
  /** 文件编辑是否需要审批 */
  requireFileApproval: boolean;
  /** 目录访问是否需要审批 */
  requireDirectoryApproval: boolean;
  /** 记录审计日志 */
  enableAuditLog: boolean;
  /** 默认审批档位（manual/auto/full/custom） */
  defaultMode: ApprovalTier;
  /** AI 审核：自动审批档位下 Critical 调用先由 LLM 三态裁决（存疑转人工） */
  aiReviewer: boolean;
}

const DEFAULT_PREFS: PermissionPreferences = {
  requireCommandApproval: true,
  requireFileApproval: true,
  requireDirectoryApproval: true,
  enableAuditLog: true,
  defaultMode: "auto",
  aiReviewer: true,
};

/** 审批档位选项（对齐 codex AskForApproval 策略）。 */
const MODE_OPTIONS: { mode: ApprovalTier; label: string; icon: typeof Shield }[] = [
  { mode: "manual", label: "手动审批", icon: Shield },
  { mode: "auto", label: "自动审批", icon: ShieldCheck },
  { mode: "full", label: "完全放行", icon: ShieldAlert },
  { mode: "custom", label: "自定义规则", icon: SlidersHorizontal },
];

/** 服务端键名（snake_case）→ 前端字段映射（aiReviewer 走嵌套的 reviewer.enabled，不在扁平映射内）。 */
const KEY_MAP: Record<Exclude<keyof PermissionPreferences, "aiReviewer">, string> = {
  requireCommandApproval: "require_command_approval",
  requireFileApproval: "require_file_approval",
  requireDirectoryApproval: "require_directory_approval",
  enableAuditLog: "enable_audit_log",
  defaultMode: "default_mode",
};

function fromServer(raw: Record<string, unknown>): PermissionPreferences {
  const prefs = { ...DEFAULT_PREFS };
  for (const k of Object.keys(KEY_MAP) as (keyof typeof KEY_MAP)[]) {
    const v = raw[KEY_MAP[k]];
    if (k === "defaultMode") {
      if (typeof v === "string" && MODE_OPTIONS.some((m) => m.mode === v)) {
        (prefs as Record<string, unknown>)[k] = v;
      }
    } else if (typeof v === "boolean") {
      (prefs as Record<string, unknown>)[k] = v;
    }
  }
  const reviewer = raw.reviewer as Record<string, unknown> | undefined;
  if (typeof reviewer?.enabled === "boolean") prefs.aiReviewer = reviewer.enabled;
  return prefs;
}

function toServer(prefs: PermissionPreferences): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(KEY_MAP) as (keyof typeof KEY_MAP)[]) {
    out[KEY_MAP[k]] = prefs[k];
  }
  // 只提交开关；model / timeout / 意图配额等字段由服务端保留（reviewer 按键合并）。
  out.reviewer = { enabled: prefs.aiReviewer };
  return out;
}

function ToggleRow({
  icon,
  title,
  description,
  checked,
  onChange,
}: {
  icon: React.ReactNode;
  title: string;
  description: string;
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-3">
      <div className="flex items-start gap-3">
        <div className="mt-0.5 text-[var(--color-text-tertiary)]">{icon}</div>
        <div>
          <div className="text-sm font-semibold text-[var(--color-text-primary)]">{title}</div>
          <div className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{description}</div>
        </div>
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

/** 权限与安全：命令/文件/目录审批规则（对接 /v1/settings 权限分节）。 */
export function PermissionSettings() {
  const { addToast } = useToastStore();
  const [prefs, setPrefs] = useState<PermissionPreferences>(DEFAULT_PREFS);
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const section = (raw as Record<string, unknown>).permission as Record<string, unknown> | undefined;
        if (section) setPrefs(fromServer(section));
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const update = <K extends keyof PermissionPreferences>(key: K, value: PermissionPreferences[K]) =>
    setPrefs((p) => ({ ...p, [key]: value }));

  const handleSave = async () => {
    setSaving(true);
    try {
      await settingsApi.updateSection("permission", toServer(prefs));
      addToast("success", "已保存", "权限规则已更新。");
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
            <Shield size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">权限与安全</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              命令、文件与目录审批规则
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
                <h4 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">默认审批档位</h4>
                <p className="mb-3 text-xs text-[var(--color-text-tertiary)]">
                  新会话默认采用的审批策略（可在对话输入区工具栏实时切换）。
                </p>
                <div className="grid grid-cols-2 gap-2">
                  {MODE_OPTIONS.map((m) => {
                    const Icon = m.icon;
                    const active = prefs.defaultMode === m.mode;
                    return (
                      <button
                        key={m.mode}
                        onClick={() => update("defaultMode", m.mode)}
                        className={`flex items-center gap-2 rounded-md border px-3 py-2.5 text-left text-sm transition-colors ${
                          active
                            ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "border-[var(--color-border-default)] text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                        }`}
                      >
                        <Icon size={14} />
                        {m.label}
                      </button>
                    );
                  })}
                </div>
                <p className="mt-2 text-xs text-[var(--color-text-tertiary)]">
                  plan（只读探索）是独立的工作流状态：经对话区计划 toggle 或 /plan 命令进入，不占用档位。
                </p>
              </section>

              <section className="surface-panel surface-border-default">
                <div className="mb-2 flex items-center gap-2">
                  <ListChecks size={14} className="text-[var(--color-text-tertiary)]" />
                  <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">自定义审批规则</h4>
                </div>
                <p className="mb-3 text-xs text-[var(--color-text-tertiary)]">
                  按工具与内容模式（命令前缀 / 路径 glob）始终放行或拒绝；deny 优先于包括完全放行在内的一切档位。
                </p>
                <RuleEditor />
              </section>

              <section className="surface-panel surface-border-default">
                <h4 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">审批策略</h4>
                <p className="mb-2 text-xs text-[var(--color-text-tertiary)]">
                  开启后，Agent 执行相应操作前需要你的确认。
                </p>
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  <ToggleRow
                    icon={<Terminal size={16} />}
                    title="命令执行审批"
                    description="运行终端命令前需确认"
                    checked={prefs.requireCommandApproval}
                    onChange={(v) => update("requireCommandApproval", v)}
                  />
                  <ToggleRow
                    icon={<FileCode2 size={16} />}
                    title="文件编辑审批"
                    description="读写/编辑文件前需确认"
                    checked={prefs.requireFileApproval}
                    onChange={(v) => update("requireFileApproval", v)}
                  />
                  <ToggleRow
                    icon={<FolderOpen size={16} />}
                    title="目录访问审批"
                    description="访问工作区之外的目录需确认"
                    checked={prefs.requireDirectoryApproval}
                    onChange={(v) => update("requireDirectoryApproval", v)}
                  />
                  <ToggleRow
                    icon={<Sparkles size={16} />}
                    title="AI 审核"
                    description="自动审批档位下，高风险操作先由 AI 结合你的意图裁决，存疑转人工"
                    checked={prefs.aiReviewer}
                    onChange={(v) => update("aiReviewer", v)}
                  />
                </div>
              </section>

              <section className="surface-panel surface-border-default">
                <h4 className="mb-2 text-sm font-semibold text-[var(--color-text-primary)]">审计</h4>
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  <ToggleRow
                    icon={<Shield size={16} />}
                    title="记录审计日志"
                    description="记录关键操作，便于回溯"
                    checked={prefs.enableAuditLog}
                    onChange={(v) => update("enableAuditLog", v)}
                  />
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
