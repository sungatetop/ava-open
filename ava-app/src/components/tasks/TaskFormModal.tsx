import { useEffect, useRef, useState } from "react";
import { ChevronDown, FolderOpen } from "lucide-react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { workspacesApi, type Workspace } from "../../api/workspaces";
import { useChatStore } from "../../store/chatStore";
import { Modal } from "../common/Modal";
import type { SessionMode, TaskInput } from "../../types/task";

type FrequencyMode = "daily" | "interval" | "cron";

export function TaskFormModal({
  initial,
  title,
  onClose,
  onSave,
}: {
  initial?: TaskInput;
  title: string;
  onClose: () => void;
  onSave: (input: TaskInput) => Promise<void>;
}) {
  const [mode, setMode] = useState<FrequencyMode>(() => (initial ? parseMode(initial.cron) : "daily"));
  const [dailyTime, setDailyTime] = useState("08:30");
  const [intervalValue, setIntervalValue] = useState(1);
  const [intervalUnit, setIntervalUnit] = useState<"s" | "m" | "h" | "d">("h");
  const [cronRaw, setCronRaw] = useState("0 30 8 * * *");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [prompt, setPrompt] = useState(initial?.prompt ?? "");
  const [workspacePath, setWorkspacePath] = useState(initial?.workspace_path ?? "");
  const [wsObj, setWsObj] = useState<Workspace | null>(null);
  const [wsOpen, setWsOpen] = useState(false);
  const [wsError, setWsError] = useState<string | null>(null);
  // 下拉面板用 fixed 定位（基于按钮 rect），避免被 Modal 内容区的 overflow 裁剪。
  const wsBtnRef = useRef<HTMLButtonElement>(null);
  const [wsRect, setWsRect] = useState<{ top?: number; bottom?: number; left: number; width: number } | null>(null);
  const [sessionMode, setSessionMode] = useState<SessionMode>(initial?.session_mode ?? "independent");
  const [saving, setSaving] = useState(false);
  // 工作空间数据源与主界面对话区一致（chatStore），保证列表同步。
  const workspaces = useChatStore((s) => s.workspaces);
  const refreshSessions = useChatStore((s) => s.refreshSessions);

  // 未指定工作目录时，自动回填当前激活工作空间路径，便于用户确认执行位置。
  useEffect(() => {
    if (initial?.workspace_path) return;
    let cancelled = false;
    workspacesApi
      .getActive()
      .then((res) => {
        if (!cancelled && res.path) setWorkspacePath(res.path);
      })
      .catch(() => {
        // 获取失败时保持留空，由用户自行填写。
      });
    return () => {
      cancelled = true;
    };

  }, [initial?.workspace_path]);

  // 编辑回填：解析 cron 反算 UI 状态。
  useEffect(() => {
    if (!initial) return;
    const cron = initial.cron;
    if (cron.startsWith("*/")) {
      setMode("interval");
      const unit = cron.charAt(cron.length - 1) as "s" | "m" | "h" | "d";
      const val = parseInt(cron.substring(2, cron.length - 1), 10);
      setIntervalValue(val || 1);
      setIntervalUnit(["s", "m", "h", "d"].includes(unit) ? unit : "h");
    } else {
      const parts = cron.split(/\s+/);
      if (parts.length >= 6) {
        const minute = parts[1].padStart(2, "0");
        const hour = parts[2].padStart(2, "0");
        const dow = parts[5];
        if (dow === "*" || dow === "?") {
          setMode("daily");
          setDailyTime(`${hour}:${minute}`);
        } else {
          setMode("cron");
          setCronRaw(cron);
        }
      } else {
        setMode("cron");
        setCronRaw(cron);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const generateCron = (): string => {
    if (mode === "daily") {
      const [h, m] = dailyTime.split(":");
      return `0 ${parseInt(m, 10)} ${parseInt(h, 10)} * * *`;
    }
    if (mode === "interval") {
      return `*/${intervalValue}${intervalUnit}`;
    }
    return cronRaw;
  };

  // 与对话区同链路：Tauri 目录选择 → workspacesApi.create → 刷新 store → 选中。
  const toggleWsOpen = () => {
    const el = wsBtnRef.current;
    if (el) {
      const r = el.getBoundingClientRect();
      // 按钮下方空间不足时向上弹出（面板估算高度 ≈ 新建项 + 列表 max-h + padding）。
      const PANEL_H = 280;
      const spaceBelow = window.innerHeight - r.bottom;
      setWsRect(
        spaceBelow < PANEL_H
          ? { bottom: window.innerHeight - r.top + 6, left: r.left, width: r.width }
          : { top: r.bottom + 6, left: r.left, width: r.width },
      );
    }
    setWsOpen((v) => !v);
    void refreshSessions();
  };

  // 面板打开期间任意容器滚动即关闭，避免 fixed 面板与按钮错位。
  useEffect(() => {
    if (!wsOpen) return;
    const close = () => setWsOpen(false);
    document.addEventListener("scroll", close, true);
    return () => document.removeEventListener("scroll", close, true);
  }, [wsOpen]);

  const handleCreateWorkspace = async () => {
    setWsError(null);
    // 浏览器模式无 Tauri 壳，plugin-dialog 的 openDialog 依赖 invoke 会裸抛
    // `Cannot read properties of undefined (reading 'invoke')`（UX 报告缺陷⑤）：
    // 提前拦截，给出用户可读指引而非技术异常。
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      setWsError("目录选择器仅在桌面客户端可用；浏览器端请使用桌面客户端创建工作空间");
      return;
    }
    let selected: string | string[] | null;
    try {
      selected = await openDialog({
        directory: true,
        multiple: false,
        title: "选择工作空间目录",
      });
    } catch (err) {
      setWsError(err instanceof Error ? err.message : "无法打开目录选择器");
      return;
    }
    const path = Array.isArray(selected) ? selected[0] : selected;
    if (!path) return; // 用户取消

    try {
      const created = await workspacesApi.create(path);
      await refreshSessions();
      setWsObj(created);
      setWorkspacePath(created.path);
      setWsOpen(false);
    } catch (err) {
      setWsError(err instanceof Error ? err.message : "创建失败");
    }
  };

  const submit = async () => {
    if (!description.trim() || !prompt.trim()) return;
    setSaving(true);
    try {
      await onSave({
        description: description.trim(),
        cron: generateCron(),
        prompt: prompt.trim(),
        workspace_path: workspacePath.trim() || null,
        session_mode: sessionMode,
      });
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal isOpen onClose={onClose} title={title} type="info" size="4xl" hideFooter>
      <div className="grid grid-cols-1 gap-5 md:grid-cols-[5fr_7fr]">
        <div className="space-y-4">
          <Field label="任务名称">
            <input
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="例如：每日生成行业研报摘要"
              className={inputCls}
            />
          </Field>

          <div>
            <label className="mb-1 block text-12 text-[var(--color-text-tertiary)]">调度频率</label>
            <div className="flex gap-1 field-sm p-1">
              {(["daily", "interval", "cron"] as const).map((m) => (
                <button
                  key={m}
                  type="button"
                  onClick={() => setMode(m)}
                  className={`flex-1 rounded-sm px-2 py-1.5 text-11 font-semibold transition-colors ${
                    mode === m
                      ? "bg-[var(--color-accent)] text-[var(--color-text-on-accent)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  {m === "daily" ? "每日" : m === "interval" ? "间隔" : "高级"}
                </button>
              ))}
            </div>
          </div>

          <div className="rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] p-4">
            {mode === "daily" && (
              <div className="flex items-center gap-3">
                <span className="text-12 font-semibold text-[var(--color-text-primary)]">每天</span>
                <input type="time" value={dailyTime} onChange={(e) => setDailyTime(e.target.value)} className={inputCls} />
              </div>
            )}
            {mode === "interval" && (
              <div className="flex items-center gap-3">
                <span className="text-12 text-[var(--color-text-primary)]">每隔</span>
                <input
                  type="number"
                  min={1}
                  value={intervalValue}
                  onChange={(e) => setIntervalValue(parseInt(e.target.value, 10) || 1)}
                  className={`${inputCls} w-20`}
                />
                <select value={intervalUnit} onChange={(e) => setIntervalUnit(e.target.value as "s" | "m" | "h" | "d")} className={inputCls}>
                  <option value="s">秒</option>
                  <option value="m">分钟</option>
                  <option value="h">小时</option>
                  <option value="d">天</option>
                </select>
              </div>
            )}
            {mode === "cron" && (
              <div className="space-y-2">
                <label className="block text-11 text-[var(--color-text-tertiary)]">CRON 表达式</label>
                <input value={cronRaw} onChange={(e) => setCronRaw(e.target.value)} placeholder="0 30 8 * * *" className={`${inputCls} font-mono`} />
                <p className="text-11 text-[var(--color-text-tertiary)] opacity-70">秒 分 时 日 月 周（支持 6 位格式）</p>
              </div>
            )}
          </div>

          <div>
            <span className="mb-1 block text-12 text-[var(--color-text-tertiary)]">工作空间（可选）</span>
            <div className="relative">
              <button
                ref={wsBtnRef}
                type="button"
                onClick={toggleWsOpen}
                className={`${inputCls} flex items-center justify-between gap-2 text-left`}
              >
                <span className={`truncate ${wsObj || workspacePath ? "" : "text-[var(--color-text-tertiary)]"}`}>
                  {wsObj?.name || workspacePath || "选择工作空间"}
                </span>
                <ChevronDown size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              </button>
              {wsOpen && (
                <>
                  <div className="fixed inset-0 z-[calc(var(--z-dropdown)-1)]" onClick={() => setWsOpen(false)} />
                  <div
                    className="fixed z-[var(--z-dropdown)] rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition"
                    style={{ top: wsRect?.top, bottom: wsRect?.bottom, left: wsRect?.left, width: wsRect?.width }}
                  >
                    <button
                      type="button"
                      onClick={() => void handleCreateWorkspace()}
                      className="flex w-full items-center gap-2 border-b border-[var(--color-border-default)] px-3 py-2 text-left text-13 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                    >
                      <FolderOpen size={14} />
                      打开新目录
                    </button>
                    {wsError && (
                      <div className="border-b border-[var(--color-border-default)] px-3 py-2 text-11 text-[var(--color-error)]">{wsError}</div>
                    )}
                    {workspaces.length === 0 && (
                      <div className="px-3 py-2 text-13 text-[var(--color-text-tertiary)]">暂无工作空间</div>
                    )}
                    <div className="max-h-56 overflow-y-auto custom-scrollbar">
                      {workspaces.map((w) => (
                        <button
                          key={w.id}
                          type="button"
                          onClick={() => {
                            setWsObj(w);
                            setWorkspacePath(w.path);
                            setWsOpen(false);
                          }}
                          className={`flex w-full flex-col items-start gap-0.5 px-3 py-2 text-left transition-colors hover:bg-[var(--color-bg-hover)] ${
                            w.path === workspacePath ? "bg-[var(--color-accent-subtle)]" : ""
                          }`}
                        >
                          <span className={`text-13 ${w.path === workspacePath ? "text-[var(--color-accent)]" : "text-[var(--color-text-primary)]"}`}>
                            {w.name}
                          </span>
                          <span className="w-full truncate text-11 text-[var(--color-text-tertiary)]">{w.path}</span>
                        </button>
                      ))}
                    </div>
                  </div>
                </>
              )}
            </div>
          </div>
          <div>
            <label className="mb-1 block text-12 text-[var(--color-text-tertiary)]">会话模式</label>
            <div className="flex gap-1 field-sm p-1">
              {(["independent", "single"] as const).map((m) => (
                <button
                  key={m}
                  type="button"
                  onClick={() => setSessionMode(m)}
                  className={`flex-1 rounded-sm px-2 py-1.5 text-11 font-semibold transition-colors ${
                    sessionMode === m
                      ? "bg-[var(--color-accent)] text-[var(--color-text-on-accent)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  {m === "independent" ? "独立会话" : "单会话"}
                </button>
              ))}
            </div>
            <p className="mt-1 text-11 text-[var(--color-text-tertiary)] opacity-70">
              {sessionMode === "independent"
                ? "每次触发开启新会话，互不干扰"
                : "每次触发在同一会话继续，具备跨轮上下文记忆"}
            </p>
          </div>
        </div>

        <div className="flex flex-col">
          <div className="flex flex-1 flex-col field">
            <div className="flex items-center justify-between border-b border-[var(--color-border-subtle)] px-3 py-2">
              <span className="text-12 text-[var(--color-text-tertiary)]">任务描述</span>
              <span className="text-11 text-[var(--color-text-tertiary)] opacity-70">{prompt.length} 字</span>
            </div>
            <textarea
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              placeholder="输入需要 AI 自动执行的指令内容…"
              className="min-h-[320px] flex-1 resize-y rounded-b-md bg-transparent px-3 py-2.5 text-13 text-[var(--color-text-primary)] outline-none"
            />
          </div>
        </div>
      </div>

      <div className="mt-5 flex justify-end gap-2">
        <button
          onClick={onClose}
          className="rounded-sm border border-[var(--color-border-default)] px-4 py-2 text-13 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-input)]"
        >
          取消
        </button>
        <button
          onClick={submit}
          disabled={saving || !description.trim() || !prompt.trim()}
          className="rounded-sm bg-[var(--color-accent)] px-4 py-2 text-13 font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
        >
          {saving ? "保存中…" : initial ? "更新自动化" : "创建自动化"}
        </button>
      </div>
    </Modal>
  );
}

function parseMode(cron: string): FrequencyMode {
  if (cron.startsWith("*/")) return "interval";
  const parts = cron.split(/\s+/);
  if (parts.length >= 6) {
    return parts[5] === "*" || parts[5] === "?" ? "daily" : "cron";
  }
  return "cron";
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <label className="block">
      <span className="mb-1 block text-12 text-[var(--color-text-tertiary)]">{label}</span>
      {children}
    </label>
  );
}

const inputCls =
  "w-full field-sm px-3 py-2 text-13 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";
