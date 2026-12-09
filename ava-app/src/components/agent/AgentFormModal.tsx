import { useState } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import type { AgentInput } from "../../types/agent";
import { DomainCombo, type DomainOption } from "./DomainCombo";
import { SkillPicker } from "./SkillPicker";
import { AvatarPicker } from "./AvatarPicker";

const inputCls =
  "w-full field-sm px-3 py-2 text-13 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-quaternary)] focus:border-[var(--color-border-focus)]";

/** 创建智能体表单：字段与 AgentDef 对齐（tools 不提供编辑，默认与主智能体一致）。
 *  编辑已有智能体不在本表单——统一走详情弹窗双态编辑。 */
export function AgentFormModal({
  initial,
  domains,
  title,
  onClose,
  onSave,
}: {
  initial: AgentInput;
  domains: DomainOption[];
  title: string;
  onClose: () => void;
  onSave: (input: AgentInput) => Promise<void>;
}) {
  const [form, setForm] = useState<AgentInput>(initial);
  const [saving, setSaving] = useState(false);
  const set = (patch: Partial<AgentInput>) => setForm((f) => ({ ...f, ...patch }));
  const canSubmit = form.agent_name.trim() && form.agent_role.trim();

  const submit = async () => {
    if (!canSubmit || saving) return;
    setSaving(true);
    try {
      await onSave({
        ...form,
        traits: form.traits.map((t) => t.trim()).filter(Boolean),
      });
    } finally {
      setSaving(false);
    }
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[var(--z-modal-backdrop)] flex items-center justify-center bg-[var(--overlay-backdrop)] p-4"
      onClick={onClose}
    >
      <div
        className="flex max-h-[90vh] w-full max-w-xl flex-col rounded-lg bg-[var(--color-bg-panel)] shadow-[var(--shadow-xl)]"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape" && !saving) {
            e.stopPropagation();
            onClose();
          }
        }}
      >
        <div className="flex items-center justify-between p-6 pb-4">
          <h3 className="text-15 font-semibold text-[var(--color-text-primary)]">{title}</h3>
          <button
            onClick={onClose}
            aria-label="关闭"
            className="flex h-7 w-7 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <X size={14} />
          </button>
        </div>
        <div className="flex-1 space-y-3.5 overflow-y-auto px-6 pb-4 text-13 custom-scrollbar">
          <Field label="头像">
            <AvatarPicker
              value={form.avatar}
              onChange={(avatar) => set({ avatar })}
              name={form.agent_name}
            />
          </Field>
          <Field label="名称" required>
            <input
              value={form.agent_name}
              onChange={(e) => set({ agent_name: e.target.value })}
              placeholder="如：高级软件工程师"
              className={inputCls}
            />
          </Field>
          <Field label="角色" required>
            <input
              value={form.agent_role}
              onChange={(e) => set({ agent_role: e.target.value })}
              placeholder="如：技术负责人"
              className={inputCls}
            />
          </Field>
          <Field label="背景">
            <textarea
              value={form.agent_background}
              onChange={(e) => set({ agent_background: e.target.value })}
              rows={3}
              placeholder="描述该智能体的专长与经验"
              className={`${inputCls} resize-y`}
            />
          </Field>
          <Field label="特质">
            <input
              value={form.traits.join("，")}
              onChange={(e) => set({ traits: e.target.value.split(/[,，]/).map((t) => t.trim()) })}
              placeholder="如：严谨，细致"
              className={inputCls}
            />
          </Field>
          <Field label="领域">
            <DomainCombo
              value={form.domain ?? null}
              options={domains}
              onChange={(domain) => set({ domain })}
            />
          </Field>
          <Field label="技能">
            <SkillPicker selected={form.skills} onChange={(skills) => set({ skills })} />
          </Field>
          <Field label="何时使用">
            <textarea
              value={form.when_to_use ?? ""}
              onChange={(e) => set({ when_to_use: e.target.value || null })}
              rows={2}
              placeholder="描述什么场景下应使用该智能体（供广场专家委托决策参考）"
              className={`${inputCls} resize-y`}
            />
          </Field>
        </div>
        <div className="flex items-center justify-end gap-2 border-t border-[var(--color-border-subtle)] px-6 py-4">
          <button onClick={onClose} className="btn btn-secondary">
            取消
          </button>
          <button
            onClick={() => void submit()}
            disabled={!canSubmit || saving}
            className="btn btn-primary disabled:opacity-50"
          >
            {saving ? "保存中…" : "保存"}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

function Field({
  label,
  required,
  children,
}: {
  label: string;
  required?: boolean;
  children: React.ReactNode;
}) {
  return (
    <label className="block">
      <span className="mb-1 block text-12 text-[var(--color-text-tertiary)]">
        {label}
        {required && <span className="text-[var(--color-error)]"> *</span>}
      </span>
      {children}
    </label>
  );
}
