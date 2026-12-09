import { useEffect, useRef, useState } from "react";
import {
  BookOpen,
  CalendarClock,
  ChevronDown,
  Code2,
  FileText,
  FolderOpen,
  LayoutTemplate,
  ListChecks,
  MoonStar,
  Newspaper,
  Pause,
  Pencil,
  Play,
  Plus,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { tasksApi } from "../../api/tasks";
import { workspacesApi, type Workspace } from "../../api/workspaces";
import { useChatStore } from "../../store/chatStore";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import { TASK_TEMPLATES, type TaskTemplate } from "../../constants/taskTemplates";
import type { ScheduledTask, SessionMode, TaskInput } from "../../types/task";

type FrequencyMode = "daily" | "interval" | "cron";

/**
 * 模板分类 → 图标与语义 tone（对齐统一卡片语言：tone-subtle 底 + tone 色图标）。
 * tone 走 inline style 注入 CSS 变量——Tailwind v4 扫描器无法提取插值类名。
 */
const CATEGORY_STYLE: Record<string, { icon: React.ReactNode; tone: string }> = {
  汇报: { icon: <FileText size={17} />, tone: "blue" },
  资讯: { icon: <Newspaper size={17} />, tone: "cyan" },
  开发: { icon: <Code2 size={17} />, tone: "violet" },
  效率: { icon: <ListChecks size={17} />, tone: "green" },
  安全: { icon: <ShieldCheck size={17} />, tone: "rose" },
  文档: { icon: <BookOpen size={17} />, tone: "amber" },
  自主: { icon: <MoonStar size={17} />, tone: "violet" },
};

/** 分类 tone → tile 配色（inline style，规避 Tailwind 插值类名扫描限制）。 */
function toneTileStyle(tone: string): React.CSSProperties {
  return { background: `var(--tone-${tone}-subtle)`, color: `var(--tone-${tone})` };
}

/** 状态显示：彩点着色文本 + 图标 tile 配色（口径对齐团队页/编排页 STATUS_META）。 */
function statusInfo(task: ScheduledTask, isRunning: boolean): {
  label: string;
  color: string;
  ping?: boolean;
  title?: string;
  tileBg: string;
  tileColor: string;
} {
  if (!task.enabled)
    return {
      label: "已暂停", color: "var(--color-text-quaternary)",
      tileBg: "var(--color-bg-active)", tileColor: "var(--color-text-quaternary)",
    };
  if (isRunning)
    return {
      label: "运行中", color: "var(--tone-green)", ping: true,
      tileBg: "var(--tone-green-subtle)", tileColor: "var(--tone-green)",
    };
  if (task.status === "Success")
    return {
      label: "上次成功", color: "var(--color-accent)",
      tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
    };
  if (typeof task.status === "object" && "Failed" in task.status)
    return {
      label: "失败", color: "var(--color-error)", title: task.status.Failed,
      tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
    };
  return {
    label: "空闲", color: "var(--color-text-quaternary)",
    tileBg: "var(--color-accent-subtle)", tileColor: "var(--color-accent)",
  };
}

/** 短格式时间（MM-DD HH:mm），用于卡片 meta 行。 */
function formatShort(iso: string | null): string {
  if (!iso) return "从未执行";
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function TasksView() {
  const { addToast } = useToastStore();
  const [tasks, setTasks] = useState<ScheduledTask[]>([]);
  const [loading, setLoading] = useState(true);

  const [showForm, setShowForm] = useState(false);
  const [editing, setEditing] = useState<ScheduledTask | null>(null);
  const [activeTab, setActiveTab] = useState<"templates" | "mine">("templates");
  const [formSeed, setFormSeed] = useState<{ template?: TaskTemplate } | null>(null);
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [runningIds, setRunningIds] = useState<Set<string>>(new Set());

  const load = async () => {
    setLoading(true);
    try {
      setTasks(await tasksApi.list());
    } catch (err) {
      addToast("error", "加载失败", String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    load();
    // 每 5s 静默轮询任务状态（不触发 loading 骨架）：后台调度器推进任务时，
    // 运行中/上次运行/下次预计等字段需要自动更新，而非仅在进页时快照一次。
    const timer = setInterval(async () => {
      try {
        setTasks(await tasksApi.list());
      } catch {
        // 轮询失败静默忽略（如边车短暂重启），待下个周期重试。
      }
    }, 5000);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleToggle = async (t: ScheduledTask) => {
    try {
      await tasksApi.toggle(t.id, !t.enabled);
      addToast("success", "已更新", `自动化已${t.enabled ? "暂停" : "启动"}`);
      await load();
    } catch (err) {
      addToast("error", "操作失败", String(err));
    }
  };

  const handleRunNow = async (id: string) => {
    setRunningIds((prev) => new Set(prev).add(id));
    try {
      await tasksApi.runNow(id);
      addToast("success", "已开始执行", "自动化任务已立即执行一次");
      await load();
    } catch (err) {
      addToast("error", "执行失败", String(err));
    } finally {
      setRunningIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
    }
  };

  const handleDelete = async () => {
    if (!confirmId) return;
    try {
      await tasksApi.remove(confirmId);
      addToast("success", "已删除", "自动化已移除");
      setConfirmId(null);
      await load();
    } catch (err) {
      addToast("error", "删除失败", String(err));
    }
  };

  const handleSave = async (input: TaskInput) => {
    try {
      if (editing) {
        await tasksApi.update(editing.id, input);
        addToast("success", "已更新", "自动化已成功更新");
      } else {
        await tasksApi.create(input);
        addToast("success", "已创建", "自动化已成功添加");
      }
      setShowForm(false);
      setEditing(null);
      await load();
    } catch (err) {
      addToast("error", editing ? "更新失败" : "创建失败", String(err));
    }
  };

  /** 从模板创建：预填创建表单。 */
  const handleUseTemplate = (tpl: TaskTemplate) => {
    setEditing(null);
    setShowForm(true);
    // 通过 key 切换让表单重新初始化，并预填模板内容。
    setFormSeed({ template: tpl });
  };

  const categories = Array.from(new Set(TASK_TEMPLATES.map((t) => t.category)));

  return (
    <div className="h-full overflow-y-auto custom-scrollbar">
      {/* 头部 */}
      <div className="flex items-start gap-4 px-8 pt-7">
        <div>
          <h1 className="text-22 font-semibold tracking-tight text-[var(--color-text-primary)]">自动化</h1>
          <p className="mt-1.5 text-13 text-[var(--color-text-secondary)]">
            配置并管理按计划触发的 AI 自动化任务。
          </p>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-2.5">
          <button
            className="btn btn-primary"
            onClick={() => {
              setEditing(null);
              setShowForm(true);
              setFormSeed(null);
            }}
          >
            <Plus size={14} /> 创建自动化
          </button>
        </div>
      </div>

      {/* 模板 / 我的 双 Tab（下划线式，对齐插件中心） */}
      <div className="mt-4 border-b border-[var(--color-border-default)] px-8">
        <div className="flex items-center gap-1">
          <button
            className={`tab-btn ${activeTab === "templates" ? "active" : ""}`}
            onClick={() => setActiveTab("templates")}
          >
            <LayoutTemplate size={15} /> 模板 <span className="tab-count tabular-nums">{TASK_TEMPLATES.length}</span>
          </button>
          <button
            className={`tab-btn ${activeTab === "mine" ? "active" : ""}`}
            onClick={() => setActiveTab("mine")}
          >
            <CalendarClock size={15} /> 我的 <span className="tab-count tabular-nums">{tasks.length}</span>
          </button>
        </div>
      </div>

      {/* 内容区 */}
      <div className="px-8 pb-10 pt-4">
        {activeTab === "templates" ? (
          <div>
            {categories.map((cat) => {
              const list = TASK_TEMPLATES.filter((t) => t.category === cat);
              return (
                <div key={cat}>
                  <div className="group-title">
                    {cat}
                    <span className="inline-flex h-[17px] items-center rounded-full bg-[var(--color-bg-active)] px-2 text-11 font-semibold tabular-nums text-[var(--color-text-tertiary)]">
                      {list.length}
                    </span>
                  </div>
                  <div className="card-grid">
                    {list.map((tpl) => (
                      <TemplateCard key={tpl.id} template={tpl} onUse={() => handleUseTemplate(tpl)} />
                    ))}
                  </div>
                </div>
              );
            })}
          </div>
        ) : loading ? (
          <div className="flex h-40 items-center justify-center text-13 text-[var(--color-text-tertiary)]">
            加载中…
          </div>
        ) : tasks.length === 0 ? (
          <div className="empty-state">
            <div className="es-ico">
              <CalendarClock size={20} />
            </div>
            <div className="es-title">还没有自定义自动化</div>
            <div className="es-sub">创建一个自动化，或从「模板」快速开始</div>
            <button
              className="btn btn-secondary"
              onClick={() => {
                setEditing(null);
                setShowForm(true);
                setFormSeed(null);
              }}
            >
              <Plus size={14} /> 创建自动化
            </button>
          </div>
        ) : (
          <div className="card-grid">
            {tasks.map((t) => (
              <TaskCard
                key={t.id}
                task={t}
                isRunning={t.status === "Running" || runningIds.has(t.id)}
                onToggle={() => handleToggle(t)}
                onRun={() => handleRunNow(t.id)}
                onEdit={() => {
                  setEditing(t);
                  setShowForm(true);
                }}
                onDelete={() => setConfirmId(t.id)}
              />
            ))}
          </div>
        )}
      </div>

      {showForm && (
        <TaskFormModal
          key={formSeed ? formSeed.template?.id ?? "template" : editing ? editing.id : "new"}
          initial={editing ? toInput(editing) : formSeed?.template ? templateToInput(formSeed.template) : undefined}
          title={editing ? "编辑自动化" : "创建自动化"}
          onClose={() => {
            setShowForm(false);
            setEditing(null);
            setFormSeed(null);
          }}
          onSave={handleSave}
        />
      )}

      <Modal
        isOpen={confirmId !== null}
        onClose={() => setConfirmId(null)}
        onConfirm={handleDelete}
        title="移除自动化"
        message="您确定要移除此自动化吗？此操作不可撤销。"
        type="warning"
        confirmText="确认"
        cancelText="取消"
      />
    </div>
  );
}

function toInput(t: ScheduledTask): TaskInput {
  return {
    description: t.description,
    cron: t.cron,
    prompt: t.prompt,
    workspace_path: t.workspace_path ?? null,
    session_mode: t.session_mode ?? "independent",
  };
}

function templateToInput(tpl: TaskTemplate): TaskInput {
  return {
    description: tpl.name,
    cron: tpl.cron,
    prompt: tpl.prompt,
    workspace_path: null,
    session_mode: tpl.session_mode ?? "independent",
  };
}

/** 预设模板卡片：统一卡片语言（tone tile + 整卡可点 + hover 淡入「使用」）。 */
function TemplateCard({
  template,
  onUse,
}: {
  template: TaskTemplate;
  onUse: () => void;
}) {
  const style = CATEGORY_STYLE[template.category] ?? { icon: <CalendarClock size={17} />, tone: "blue" };
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onUse}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onUse();
        }
      }}
      className="group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40"
    >
      <div className="flex items-start gap-2.5">
        <div
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={toneTileStyle(style.tone)}
        >
          {style.icon}
        </div>
        <div className="flex min-w-0 flex-1 items-center gap-1.5 pt-1.5">
          <span className="min-w-0 whitespace-normal text-sm font-semibold text-[var(--color-text-primary)]">
            {template.name}
          </span>
          <span
            className="shrink-0 rounded-full px-2 py-px text-10 font-semibold"
            style={toneTileStyle(style.tone)}
          >
            {template.category}
          </span>
        </div>
      </div>
      <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {template.description}
      </p>
      <div className="rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2.5">
        <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-secondary)]">
          {template.prompt}
        </p>
      </div>
      <div className="mt-auto flex items-center gap-2 border-t border-[var(--color-border-subtle)] pt-2.5">
        {/* UX 报告 V5：卡片展示人类可读调度描述，tooltip 保留原始 CRON 表达式 */}
        <Tooltip content={cronTooltip(template.cron)} variant="multiline" wrapperClassName="block min-w-0">
          <span className="block truncate text-11 text-[var(--color-text-quaternary)]">
            {describeCron(template.cron)}
          </span>
        </Tooltip>
        <button
          onClick={(e) => {
            e.stopPropagation();
            onUse();
          }}
          className="ml-auto inline-flex h-6 shrink-0 translate-x-0.5 items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] opacity-0 transition-all hover:bg-[var(--color-accent-hover)] group-hover:translate-x-0 group-hover:opacity-100 group-focus-within:translate-x-0 group-focus-within:opacity-100"
        >
          <Plus size={11} /> 使用模板
        </button>
      </div>
    </div>
  );
}

/**
 * cron → 人类可读调度描述（UX 报告 V5：模板卡/任务卡直接展示裸 CRON
 * 表达式对新用户不可读）。覆盖本系统生成器产出的两类形态：
 * 间隔形态（星号开头 + 数字 + 单位后缀，如「每 10 小时」）与每日/每周
 * 形态（6 字段且周位为星号或问号，如「每天 10:30」「每周五 17:00」）；
 * 其余（自定义 cron）原样返回，由 tooltip 承载完整表达式。
 */
function describeCron(cron: string): string {
  if (cron.startsWith("*/")) {
    const unitChar = cron.charAt(cron.length - 1);
    const val = parseInt(cron.substring(2, cron.length - 1), 10);
    const unitLabel =
      unitChar === "s"
        ? "秒"
        : unitChar === "m"
          ? "分钟"
          : unitChar === "h"
            ? "小时"
            : unitChar === "d"
              ? "天"
              : null;
    if (val > 0 && unitLabel) {
      return `每 ${val} ${unitLabel}`;
    }
    return cron;
  }
  const parts = cron.split(/\s+/);
  if (parts.length >= 6) {
    const time = `${parts[2].padStart(2, "0")}:${parts[1].padStart(2, "0")}`;
    const dow = parts[5];
    if (dow === "*" || dow === "?") {
      return `每天 ${time}`;
    }
    if (/^[1-7]$/.test(dow)) {
      return `每周${"一二三四五六日"[Number(dow) - 1]} ${time}`;
    }
  }
  return cron;
}

/** 卡片 tooltip：可读化成功时同时给出可读描述与原始 CRON，失败仅原始表达式。 */
function cronTooltip(cron: string): string {
  const readable = describeCron(cron);
  return readable === cron ? `CRON：${cron}` : `调度：${readable}（CRON：${cron}）`;
}

/** 自动化任务卡片：统一卡片语言（状态彩点 + hover 淡入操作组 + 点分隔 meta）。 */
function TaskCard({
  task,
  isRunning,
  onToggle,
  onRun,
  onEdit,
  onDelete,
}: {
  task: ScheduledTask;
  isRunning: boolean;
  onToggle: () => void;
  onRun: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const info = statusInfo(task, isRunning);
  const open = () => onEdit();
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={open}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          open();
        }
      }}
      className="group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40"
    >
      <div className="flex items-start gap-2.5">
        <div
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={{ background: info.tileBg, color: info.tileColor }}
        >
          <CalendarClock size={17} />
        </div>
        <div className="min-w-0 flex-1">
          {/* 非 hover 完整显示（可换行），hover 操作组出现时截断避让 */}
          <div className="whitespace-normal text-sm font-semibold text-[var(--color-text-primary)] group-hover:truncate group-focus-within:truncate">
            {task.description}
          </div>
          {/* 状态行：彩点 + 着色文本 · 会话模式 */}
          <div className="mt-0.5 flex items-center gap-1.5 text-11">
            <span className="relative flex h-1.5 w-1.5 shrink-0">
              {info.ping && (
                <span
                  className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-75"
                  style={{ background: info.color }}
                />
              )}
              <span
                className="relative inline-flex h-1.5 w-1.5 rounded-full"
                style={{ background: info.color }}
              />
            </span>
            <Tooltip content={info.title ?? ""} disabled={!info.title} side="top">
              <span className="shrink-0 whitespace-nowrap font-semibold" style={{ color: info.color }}>
                {info.label}
              </span>
            </Tooltip>
            <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
            {task.source === "butler" ? (
              <Tooltip
                content="管家自主创建的提醒任务：触发时向管家投递提醒信件，不派生执行会话"
                variant="multiline"
                side="top"
              >
                <span
                  className="shrink-0 whitespace-nowrap rounded-full px-2 font-semibold"
                  style={toneTileStyle("violet")}
                >
                  管家自设
                </span>
              </Tooltip>
            ) : (
              <Tooltip
                content={
                  task.session_mode === "single" && !task.session_id
                    ? "首次触发时自动创建并绑定会话"
                    : task.session_mode === "single"
                      ? `绑定会话：${task.session_id}`
                      : ""
                }
                variant="multiline"
                disabled={task.session_mode !== "single"}
                side="top"
                wrapperClassName="inline-flex min-w-0"
              >
                <span className="min-w-0 truncate whitespace-nowrap text-[var(--color-text-quaternary)]">
                  {task.session_mode === "single" ? "单会话" : "独立会话"}
                </span>
              </Tooltip>
            )}
          </div>
        </div>
        {/* hover / focus 淡入操作组（非 hover 不占位，替代常驻底栏按钮） */}
        <div className="hidden shrink-0 translate-x-0.5 items-center gap-1 transition-all group-hover:translate-x-0 group-hover:flex group-focus-within:translate-x-0 group-focus-within:flex">
          <Tooltip
            content="管家自设任务到点自动提醒，不支持手动执行"
            disabled={task.source !== "butler"}
            side="top"
          >
            <button
              onClick={(e) => {
                e.stopPropagation();
                onRun();
              }}
              disabled={isRunning || task.source === "butler"}
              className="inline-flex h-6 items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:cursor-default disabled:opacity-50"
            >
              <Play size={11} /> {isRunning ? "执行中" : "执行"}
            </button>
          </Tooltip>
          <Tooltip content="编辑" side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onEdit();
              }}
              aria-label="编辑"
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)]"
            >
              <Pencil size={13} />
            </button>
          </Tooltip>
          <Tooltip content={task.enabled ? "暂停" : "启动"} side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onToggle();
              }}
              aria-label={task.enabled ? "暂停" : "启动"}
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)]"
            >
              {task.enabled ? <Pause size={13} /> : <Play size={13} />}
            </button>
          </Tooltip>
          <Tooltip content="删除" side="top">
            <button
              onClick={(e) => {
                e.stopPropagation();
                onDelete();
              }}
              aria-label="删除"
              className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
            >
              <Trash2 size={13} />
            </button>
          </Tooltip>
        </div>
      </div>
      <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {task.prompt}
      </p>
      {/* 底部 meta：cron · 上次运行 · 下次预计（点分隔） */}
      <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-subtle)] pt-2.5 text-11">
        <Tooltip content={cronTooltip(task.cron)} variant="multiline" side="top" wrapperClassName="inline-flex shrink-0">
          <span className="shrink-0 text-[var(--color-text-quaternary)]">
            {describeCron(task.cron)}
          </span>
        </Tooltip>
        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
        <Tooltip
          content={task.last_run ? `上次运行：${new Date(task.last_run).toLocaleString()}` : "从未执行"}
          variant="multiline"
          side="top"
          wrapperClassName="block min-w-0"
        >
          <span className="block truncate text-[var(--color-text-quaternary)]">
            {task.last_run ? `上次 ${formatShort(task.last_run)}` : "从未执行"}
          </span>
        </Tooltip>
        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
        {task.enabled ? (
          <Tooltip
            content={task.next_run ? `下次预计：${new Date(task.next_run).toLocaleString()}` : ""}
            variant="multiline"
            disabled={!task.next_run}
            side="top"
            wrapperClassName="block min-w-0"
          >
            <span className="block truncate font-medium tabular-nums text-[var(--color-accent)]">
              下次 {formatShort(task.next_run)}
            </span>
          </Tooltip>
        ) : (
          <span className="text-[var(--color-text-quaternary)]">已暂停</span>
        )}
      </div>
    </div>
  );
}

function TaskFormModal({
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
