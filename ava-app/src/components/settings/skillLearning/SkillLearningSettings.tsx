import { useCallback, useEffect, useState } from "react";
import { Sparkles, Save, Loader2, RefreshCw, Wand2, ArrowUpCircle, Eraser, Bot, Wrench, User, BookOpen, ScrollText, Eye } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { settingsApi } from "../../../api/settings";
import {
  skillLearningApi,
  SkillLearningStatus,
  InstinctEntry,
  Observation,
} from "../../../api/skillLearning";

/** 服务端分节原始形状。 */
interface SkillLearningSection {
  enabled: boolean;
  backend: "heuristic" | "llm";
}

const DEFAULT_SECTION: SkillLearningSection = { enabled: false, backend: "heuristic" };

const EVENT_LABEL: Record<Observation["event"], string> = {
  user_message: "用户消息",
  assistant_message: "助手消息",
  tool_start: "工具开始",
  tool_complete: "工具结果",
};

const STATUS_STYLE: Record<string, string> = {
  Active: "bg-[var(--color-success-subtle)] text-[var(--color-success)]",
  Pending: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]",
  ConflictHold: "bg-[var(--color-error-subtle)] text-[var(--color-error)]",
};

/** 状态中文标签。 */
const STATUS_LABEL: Record<string, string> = {
  Pending: "待激活",
  Active: "生效中",
  Stale: "已过期",
  Superseded: "已被取代",
  Retired: "已停用",
  Archived: "已归档",
  ConflictHold: "冲突搁置",
};

function statusStyle(status: string): string {
  return STATUS_STYLE[status] || "bg-[var(--color-border-default)] text-[var(--color-text-tertiary)]";
}

function statusLabel(status: string): string {
  return STATUS_LABEL[status] || status;
}

function formatTime(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString();
}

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
    <div className="flex items-center justify-between gap-4 py-3">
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

/** 自动学习设置：开关、分析后端、运行统计与行为准则管理操作。 */
export function SkillLearningSettings() {
  const { addToast } = useToastStore();
  const [section, setSection] = useState<SkillLearningSection>(DEFAULT_SECTION);
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);
  const [status, setStatus] = useState<SkillLearningStatus | null>(null);
  const [instincts, setInstincts] = useState<InstinctEntry[]>([]);
  const [observations, setObservations] = useState<Observation[]>([]);
  const [projectFilter, setProjectFilter] = useState("all");
  const [busy, setBusy] = useState<string | null>(null);

  const loadData = useCallback(
    async (filter: string) => {
      try {
        const [st, inst, obs] = await Promise.all([
          skillLearningApi.status(),
          skillLearningApi.instincts(filter),
          skillLearningApi.observations(filter, 30),
        ]);
        setStatus(st);
        setInstincts(inst.instincts || []);
        setObservations(obs.observations || []);
      } catch (err) {
        addToast("error", "加载失败", String(err));
      }
       
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    []
  );

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const sec = (raw as Record<string, unknown>).skillLearning as SkillLearningSection | undefined;
        if (sec) setSection({ enabled: Boolean(sec.enabled), backend: sec.backend === "llm" ? "llm" : "heuristic" });
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    loadData("all");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleSave = async () => {
    setSaving(true);
    try {
      await settingsApi.updateSection("skillLearning", { ...section });
      addToast("success", "已保存", "自动学习设置已更新，下一个会话生效。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  const runAction = async (name: string, fn: () => Promise<string>) => {
    setBusy(name);
    try {
      const msg = await fn();
      addToast("success", "操作完成", msg);
      await loadData(projectFilter);
    } catch (err) {
      addToast("error", "操作失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleEvolve = () =>
    runAction("evolve", async () => {
      const r = await skillLearningApi.evolve();
      return `已处理 ${r.projects_processed} 个项目的调度。`;
    });

  const handlePromote = () =>
    runAction("promote", async () => {
      const r = await skillLearningApi.promote();
      return `晋升 ${r.promoted.length} 条系统级行为准则。`;
    });

  const handlePrune = () =>
    runAction("prune", async () => {
      const r = await skillLearningApi.prune();
      return `衰减 ${r.decayed} 条，清理 ${r.removed} 条低置信行为准则。`;
    });

  const switchProject = async (pid: string) => {
    setProjectFilter(pid);
    await loadData(pid);
  };

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <Sparkles size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">自动学习</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              从会话中观察行为模式，沉淀行为准则并自动生成技能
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
              <section className="surface-panel surface-border-default space-y-4">
                <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">学习设置</h4>
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  <ToggleRow
                    title="启用自动学习"
                    description="观察会话中的用户纠正、工具失败与重复操作，沉淀为行为准则"
                    checked={section.enabled}
                    onChange={(v) => setSection((s) => ({ ...s, enabled: v }))}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-sm font-semibold text-[var(--color-text-primary)]">分析后端</label>
                  <p className="mb-2 text-xs text-[var(--color-text-tertiary)]">
                    本地规则：纯本地规则提取，零额外开销；模型分析：调用默认模型分析，有冷却与次数节流
                  </p>
                  <div className="flex gap-2">
                    {(["heuristic", "llm"] as const).map((b) => (
                      <button
                        key={b}
                        onClick={() => setSection((s) => ({ ...s, backend: b }))}
                        className={`rounded-md border px-3 py-1.5 text-xs font-semibold transition-colors ${
                          section.backend === b
                            ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-settings-soft)]"
                        }`}
                      >
                        {b === "heuristic" ? "本地规则" : "模型分析"}
                      </button>
                    ))}
                  </div>
                </div>
                <div className="flex justify-end pt-1">
                  <button
                    onClick={handleSave}
                    disabled={saving}
                    className="inline-flex min-w-[120px] items-center justify-center gap-2 rounded-md bg-[var(--color-accent)] px-4 py-2.5 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                  >
                    {saving ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}
                    保存
                  </button>
                </div>
              </section>

              <section className="surface-panel surface-border-default">
                <div className="mb-3 flex items-center justify-between">
                  <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">运行状态</h4>
                  <div className="flex gap-2">
                    <button
                      onClick={handleEvolve}
                      disabled={busy !== null}
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-50"
                    >
                      {busy === "evolve" ? <Loader2 size={13} className="animate-spin" /> : <Wand2 size={13} />}
                      立即进化
                    </button>
                    <button
                      onClick={handlePromote}
                      disabled={busy !== null}
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-50"
                    >
                      {busy === "promote" ? <Loader2 size={13} className="animate-spin" /> : <ArrowUpCircle size={13} />}
                      跨项目晋升
                    </button>
                    <button
                      onClick={handlePrune}
                      disabled={busy !== null}
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-50"
                    >
                      {busy === "prune" ? <Loader2 size={13} className="animate-spin" /> : <Eraser size={13} />}
                      清理
                    </button>
                  </div>
                </div>
                {!status || status.projects.length === 0 ? (
                  <div className="empty-state compact">
                    <div className="es-ico">
                      <BookOpen size={18} />
                    </div>
                    <div className="es-title">暂无学习数据</div>
                    <div className="es-sub max-w-sm">
                      启用开关并使用一段时间后，这里会显示各项目的观察与行为准则统计。
                    </div>
                  </div>
                ) : (
                  <div className="space-y-2">
                    {status.projects.map((p) => (
                      <div
                        key={p.project_id}
                        className="flex items-center justify-between gap-3 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5"
                      >
                        <div className="min-w-0">
                          <div className="truncate text-sm font-semibold text-[var(--color-text-primary)]">
                            {p.project_name || p.project_id}
                          </div>
                          <div className="truncate text-xs text-[var(--color-text-tertiary)]">{p.cwd || p.project_id}</div>
                        </div>
                        <div className="flex shrink-0 gap-3 text-xs text-[var(--color-text-tertiary)]">
                          <span>观察 {p.observations}</span>
                          <span>准则 {p.instincts}</span>
                          <span className="font-semibold text-[var(--color-accent)]">活跃 {p.active_instincts}</span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </section>

              <section className="surface-panel surface-border-default">
                <div className="mb-3 flex items-center justify-between">
                  <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">行为准则</h4>
                  <select
                    value={projectFilter}
                    onChange={(e) => switchProject(e.target.value)}
                    className="h-8 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 text-xs text-[var(--color-text-primary)] outline-none"
                  >
                    <option value="all">全部项目</option>
                    <option value="global">系统级（晋升）</option>
                    {(status?.projects || []).map((p) => (
                      <option key={p.project_id} value={p.project_id}>
                        {p.project_name || p.project_id}
                      </option>
                    ))}
                  </select>
                </div>
                {instincts.length === 0 ? (
                  <div className="empty-state compact">
                    <div className="es-ico">
                      <ScrollText size={18} />
                    </div>
                    <div className="es-title">暂无行为准则</div>
                    <div className="es-sub max-w-sm">
                      用户纠正语句、工具失败重试等行为会在这里积累。
                    </div>
                  </div>
                ) : (
                  <div className="space-y-2">
                    {instincts.map((e) => (
                      <div
                        key={`${e.project_id}-${e.instinct.id}`}
                        className="rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5"
                      >
                        <div className="flex items-start justify-between gap-3">
                          <div className="min-w-0 text-xs leading-relaxed">
                            <span className="text-[var(--color-text-tertiary)]">当</span>{" "}
                            <span className="font-semibold text-[var(--color-text-primary)]">{e.instinct.trigger}</span>
                            <br />
                            <span className="text-[var(--color-text-tertiary)]">则</span>{" "}
                            <span className="text-[var(--color-text-primary)]">{e.instinct.action}</span>
                          </div>
                          <div className="flex shrink-0 flex-col items-end gap-1">
                            <span className={`rounded-full px-2 py-0.5 text-xs font-semibold ${statusStyle(e.instinct.status)}`}>
                              {statusLabel(e.instinct.status)}
                            </span>
                            {e.project_id === "global" && (
                              <span className="rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-2 py-0.5 text-xs font-semibold text-[var(--color-text-secondary)]">
                                系统级
                              </span>
                            )}
                          </div>
                        </div>
                        <div className="mt-2 flex items-center gap-2">
                          <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--color-border-default)]">
                            <div
                              className="h-full rounded-full bg-[var(--color-accent)]"
                              style={{ width: `${Math.round(e.instinct.confidence * 100)}%` }}
                            />
                          </div>
                          <span className="shrink-0 text-xs font-semibold text-[var(--color-text-tertiary)]">
                            {Math.round(e.instinct.confidence * 100)}%
                          </span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </section>

              <section className="surface-panel surface-border-default">
                <div className="mb-3 flex items-center justify-between">
                  <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">最近观察</h4>
                  <button
                    onClick={() => loadData(projectFilter)}
                    className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)]"
                  >
                    <RefreshCw size={13} />
                    刷新
                  </button>
                </div>
                {observations.length === 0 ? (
                  <div className="empty-state compact">
                    <div className="es-ico">
                      <Eye size={18} />
                    </div>
                    <div className="es-title">暂无观察记录</div>
                  </div>
                ) : (
                  <div className="space-y-1.5">
                    {observations.map((o) => (
                      <div key={o.id} className="flex items-start gap-2.5 rounded-md px-2 py-1.5 text-xs hover:bg-[var(--color-bg-settings-soft)]">
                        <div className="mt-0.5 shrink-0 text-[var(--color-text-tertiary)]">
                          {o.event === "tool_start" || o.event === "tool_complete" ? (
                            <Wrench size={12} />
                          ) : o.event === "user_message" ? (
                            <User size={12} />
                          ) : (
                            <Bot size={12} />
                          )}
                        </div>
                        <div className="min-w-0 flex-1">
                          <span className="font-semibold text-[var(--color-text-secondary)]">{EVENT_LABEL[o.event]}</span>
                          {o.tool_name && <span className="text-[var(--color-text-tertiary)]"> · {o.tool_name}</span>}
                          {o.message_text && (
                            <span className="ml-1.5 text-[var(--color-text-tertiary)]">{o.message_text.slice(0, 80)}</span>
                          )}
                          {o.tool_output && (
                            <span className="ml-1.5 text-[var(--color-text-tertiary)]">{o.tool_output.slice(0, 80)}</span>
                          )}
                        </div>
                        <span className="shrink-0 text-xs text-[var(--color-text-tertiary)]">
                          {formatTime(o.timestamp)}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </section>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
