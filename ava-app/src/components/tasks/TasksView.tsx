import { useEffect, useState } from "react";
import { CalendarClock, LayoutTemplate, Plus } from "lucide-react";
import { tasksApi } from "../../api/tasks";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { TASK_TEMPLATES, type TaskTemplate } from "../../constants/taskTemplates";
import type { ScheduledTask, TaskInput } from "../../types/task";
import { TaskCard } from "./TaskCard";
import { TaskFormModal } from "./TaskFormModal";
import { TemplateCard } from "./TemplateCard";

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
