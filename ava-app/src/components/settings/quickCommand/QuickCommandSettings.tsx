import { useEffect, useMemo, useState } from "react";
import { Command, Loader2, Pencil, Plus, Search, Trash2 } from "lucide-react";
import { useQuickCommandStore } from "../../../store/quickCommandStore";
import { useToastStore } from "../../../store/toastStore";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";
import { QuickCommandFormModal } from "./QuickCommandFormModal";
import { TEMPLATE_PLACEHOLDER } from "../../../utils/quickCommandTemplate";
import type { QuickCommand, QuickCommandInput } from "../../../types/quickCommand";

/** 快捷指令设置：用户自定义斜杠指令 + 提示词模板的增删改查与启停。 */
export function QuickCommandSettings() {
  const { addToast } = useToastStore();
  const items = useQuickCommandStore((s) => s.items);
  const status = useQuickCommandStore((s) => s.status);
  const error = useQuickCommandStore((s) => s.error);
  const ensure = useQuickCommandStore((s) => s.ensure);
  const refresh = useQuickCommandStore((s) => s.refresh);
  const create = useQuickCommandStore((s) => s.create);
  const update = useQuickCommandStore((s) => s.update);
  const remove = useQuickCommandStore((s) => s.remove);

  const [keyword, setKeyword] = useState("");
  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState<QuickCommand | null>(null);
  const [deleting, setDeleting] = useState<QuickCommand | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  useEffect(() => {
    void ensure();
  }, [ensure]);

  useEffect(() => {
    if (status === "error" && error) addToast("error", "加载快捷指令失败", error);
  }, [status, error, addToast]);

  const filtered = useMemo(() => {
    const q = keyword.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (c) =>
        c.name.toLowerCase().includes(q) ||
        c.title.toLowerCase().includes(q) ||
        c.description.toLowerCase().includes(q),
    );
  }, [items, keyword]);

  const handleSave = async (input: QuickCommandInput) => {
    if (editing) {
      await update(editing.id, input);
      addToast("success", "已保存", `快捷指令 /${input.name} 已更新。`);
    } else {
      await create(input);
      addToast("success", "已创建", `快捷指令 /${input.name} 已创建。`);
    }
  };

  const handleToggle = async (cmd: QuickCommand) => {
    setBusyId(cmd.id);
    try {
      await update(cmd.id, {
        name: cmd.name,
        title: cmd.title,
        description: cmd.description,
        template: cmd.template,
        enabled: !cmd.enabled,
        sort_order: cmd.sort_order,
      });
    } catch (err) {
      addToast("error", "操作失败", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = async () => {
    if (!deleting) return;
    setBusyId(deleting.id);
    try {
      await remove(deleting.id);
      addToast("success", "已删除", `快捷指令 /${deleting.name} 已删除。`);
      setDeleting(null);
    } catch (err) {
      addToast("error", "删除失败", err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const loading = status === "idle" || status === "loading";

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <div className="flex items-start justify-between gap-4">
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">快捷指令</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              配置常用斜杠指令与提示词模板，在会话输入区输入 / 即可调用。
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <div className="relative">
              <Search
                size={14}
                className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
              />
              <input
                value={keyword}
                onChange={(e) => setKeyword(e.target.value)}
                placeholder="搜索指令..."
                className="h-9 w-48 field pl-8 pr-3 text-13 text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
              />
            </div>
            <button
              onClick={() => void refresh()}
              className="h-9 rounded-sm border border-[var(--color-border-default)] px-3 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              刷新
            </button>
            <button
              onClick={() => {
                setEditing(null);
                setFormOpen(true);
              }}
              className="flex h-9 items-center gap-1.5 rounded-sm bg-[var(--color-accent)] px-3.5 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <Plus size={14} />
              新建指令
            </button>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6 custom-scrollbar">
        <div className="mx-auto max-w-3xl space-y-2.5">
          {loading && (
            <div className="flex items-center justify-center gap-2 py-16 text-sm text-[var(--color-text-tertiary)]">
              <Loader2 size={14} className="animate-spin" />
              正在加载快捷指令…
            </div>
          )}

          {!loading && filtered.length === 0 && (
            <div className="flex flex-col items-center gap-2.5 py-16">
              <div className="flex h-11 w-11 items-center justify-center rounded-md bg-[var(--color-bg-input)] text-[var(--color-text-tertiary)]">
                <Command size={20} />
              </div>
              <div className="text-13 font-semibold text-[var(--color-text-secondary)]">
                {keyword.trim() ? "没有匹配的指令" : "暂无快捷指令"}
              </div>
              <div className="text-xs text-[var(--color-text-tertiary)]">
                {keyword.trim() ? "换个关键词试试" : "创建第一条指令，把常用提示词沉淀下来"}
              </div>
              {!keyword.trim() && (
                <button
                  onClick={() => {
                    setEditing(null);
                    setFormOpen(true);
                  }}
                  className="mt-1 rounded-sm border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                >
                  新建第一条指令
                </button>
              )}
            </div>
          )}

          {!loading &&
            filtered.map((cmd) => (
              <div
                key={cmd.id}
                className="group surface-panel surface-border-default flex items-start gap-3 transition-colors"
              >
                <button
                  role="switch"
                  aria-checked={cmd.enabled}
                  aria-label={cmd.enabled ? "停用" : "启用"}
                  disabled={busyId === cmd.id}
                  onClick={() => void handleToggle(cmd)}
                  className={`relative mt-0.5 inline-flex h-5 w-9 shrink-0 rounded-full transition-colors disabled:opacity-50 ${
                    cmd.enabled
                      ? "bg-[var(--color-accent)]"
                      : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                  }`}
                >
                  <span
                    className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-all ${
                      cmd.enabled ? "translate-x-4.5" : "translate-x-0.5"
                    }`}
                  />
                </button>

                <div className={`min-w-0 flex-1 ${cmd.enabled ? "" : "opacity-55"}`}>
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="rounded-xs bg-[var(--tone-violet-subtle)] px-1.5 py-px font-mono text-12 leading-[1.6] text-[var(--tone-violet)]">
                      /{cmd.name}
                    </span>
                    <span className="text-13 font-semibold text-[var(--color-text-primary)]">
                      {cmd.title}
                    </span>
                    {cmd.description && (
                      <span className="text-xs text-[var(--color-text-tertiary)]">{cmd.description}</span>
                    )}
                  </div>
                  <div className="mt-1.5 truncate rounded-xs bg-[var(--color-bg-input)] px-2 py-1 font-mono text-11 text-[var(--color-text-secondary)]">
                    <TemplatePreview template={cmd.template} />
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
                  <Tooltip content="编辑" side="top">
                    <button
                      onClick={() => {
                        setEditing(cmd);
                        setFormOpen(true);
                      }}
                      aria-label="编辑"
                      className="rounded-xs p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                    >
                      <Pencil size={14} />
                    </button>
                  </Tooltip>
                  <Tooltip content="删除" side="top">
                    <button
                      onClick={() => setDeleting(cmd)}
                      aria-label="删除"
                      className="rounded-xs p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
                    >
                      <Trash2 size={14} />
                    </button>
                  </Tooltip>
                </div>
              </div>
            ))}

          <p className="pt-1 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
            提示：触发词不得与内置命令（/goal、/swarm、/plan、/compact）冲突；停用后指令仍保留配置，
            只是不出现在输入区候选。
          </p>
        </div>
      </div>

      <QuickCommandFormModal
        open={formOpen}
        command={editing}
        existing={items}
        onClose={() => setFormOpen(false)}
        onSave={handleSave}
      />

      <Modal
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        type="warning"
        size="sm"
        title="删除快捷指令"
        message={
          deleting
            ? `确定删除快捷指令 /${deleting.name}（${deleting.title}）？删除后无法恢复。`
            : undefined
        }
        confirmText="删除"
        isLoading={busyId !== null && busyId === deleting?.id}
        onConfirm={() => void handleDelete()}
      />
    </div>
  );
}

/** 模板单行预览：`{+}` 高亮为参数占位，换行折叠为箭头符号。 */
function TemplatePreview({ template }: { template: string }) {
  const parts = template.split(TEMPLATE_PLACEHOLDER);
  return (
    <>
      {parts.map((part, i) => (
        <span key={i}>
          {part.replace(/\n+/g, " ⏎ ")}
          {i < parts.length - 1 && (
            <span className="rounded-xs bg-[var(--tone-violet-subtle)] px-0.5 text-[var(--tone-violet)]">
              {TEMPLATE_PLACEHOLDER}
            </span>
          )}
        </span>
      ))}
    </>
  );
}
