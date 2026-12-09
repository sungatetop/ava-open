import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { Modal } from "../../common/Modal";
import type { QuickCommand, QuickCommandInput } from "../../../types/quickCommand";
import {
  TEMPLATE_PLACEHOLDER,
  validateQuickCommand,
  type QuickCommandFieldErrors,
} from "../../../utils/quickCommandTemplate";

interface QuickCommandFormModalProps {
  open: boolean;
  /** 编辑对象；null 表示新建。 */
  command: QuickCommand | null;
  /** 当前全部指令（重名校验用）。 */
  existing: QuickCommand[];
  onClose: () => void;
  /** 保存回调（抛出异常时由本组件展示错误并保持弹窗打开）。 */
  onSave: (input: QuickCommandInput) => Promise<void>;
}

const EMPTY = { name: "", title: "", description: "", template: "", enabled: true };

/** 快捷指令新建/编辑弹窗：触发词 + 展示名双列，模板多行编辑。 */
export function QuickCommandFormModal({
  open,
  command,
  existing,
  onClose,
  onSave,
}: QuickCommandFormModalProps) {
  const [form, setForm] = useState(EMPTY);
  const [errors, setErrors] = useState<QuickCommandFieldErrors>({});
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // 打开或切换编辑对象时重置表单。
  useEffect(() => {
    if (!open) return;
    setForm(
      command
        ? {
            name: command.name,
            title: command.title,
            description: command.description,
            template: command.template,
            enabled: command.enabled,
          }
        : EMPTY,
    );
    setErrors({});
    setSaveError(null);
    setSaving(false);
  }, [open, command]);

  const patch = (key: keyof typeof EMPTY, value: string | boolean) => {
    setForm((f) => ({ ...f, [key]: value }));
    setErrors((e) => ({ ...e, [key]: undefined }));
  };

  const handleSave = async () => {
    const nextErrors = validateQuickCommand(form, existing, command?.id);
    if (Object.keys(nextErrors).length > 0) {
      setErrors(nextErrors);
      return;
    }
    setSaving(true);
    setSaveError(null);
    try {
      await onSave({
        name: form.name.trim().replace(/^\/+/, "").toLowerCase(),
        title: form.title.trim(),
        description: form.description.trim(),
        template: form.template,
        enabled: form.enabled,
        sort_order: command?.sort_order ?? 0,
      });
      onClose();
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      isOpen={open}
      onClose={onClose}
      type="prompt"
      size="lg"
      title={command ? "编辑快捷指令" : "新建快捷指令"}
      confirmText="保存"
      isLoading={saving}
      onConfirm={() => void handleSave()}
    >
      <div className="space-y-4">
        <div className="grid grid-cols-2 gap-3">
          <div>
            <label className="mb-1.5 block text-xs font-semibold text-[var(--color-text-secondary)]">
              触发词
            </label>
            <div className="field field-sm flex items-center pl-2.5 transition-colors focus-within:border-[var(--color-border-focus)]">
              <span className="font-mono text-13 text-[var(--color-text-tertiary)]">/</span>
              <input
                value={form.name}
                onChange={(e) => patch("name", e.target.value)}
                placeholder="translate"
                spellCheck={false}
                className="h-9 flex-1 border-0 bg-transparent px-1.5 font-mono text-13 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
              />
            </div>
            {errors.name && <p className="mt-1 text-xs text-[var(--color-error)]">{errors.name}</p>}
          </div>
          <div>
            <label className="mb-1.5 block text-xs font-semibold text-[var(--color-text-secondary)]">
              展示名
            </label>
            <input
              value={form.title}
              onChange={(e) => patch("title", e.target.value)}
              placeholder="英译中"
              className="h-9 w-full field px-3 text-13 text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
            />
            {errors.title && <p className="mt-1 text-xs text-[var(--color-error)]">{errors.title}</p>}
          </div>
        </div>

        <div>
          <label className="mb-1.5 block text-xs font-semibold text-[var(--color-text-secondary)]">
            描述
            <span className="ml-1 font-normal text-[var(--color-text-tertiary)]">（可选）</span>
          </label>
          <input
            value={form.description}
            onChange={(e) => patch("description", e.target.value)}
            placeholder="一句话说明这条指令的用途"
            className="h-9 w-full field px-3 text-13 text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
          />
        </div>

        <div>
          <label className="mb-1.5 block text-xs font-semibold text-[var(--color-text-secondary)]">
            提示词模板
          </label>
          <textarea
            value={form.template}
            onChange={(e) => patch("template", e.target.value)}
            placeholder={`请将以下内容翻译成地道的中文：\n\n${TEMPLATE_PLACEHOLDER}`}
            spellCheck={false}
            className="field min-h-[160px] w-full resize-y px-3 py-2.5 font-mono text-12 leading-relaxed text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
          />
          <p className="mt-1.5 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
            用 <span className="rounded-xs bg-[var(--tone-violet-subtle)] px-1 font-mono text-[var(--tone-violet)]">{TEMPLATE_PLACEHOLDER}</span> 代表用户输入的参数，选中指令后光标会落在该位置；不含占位符时模板追加到输入框末尾。模板请勿以 <span className="font-mono">/</span> 开头。
          </p>
          {errors.template && <p className="mt-1 text-xs text-[var(--color-error)]">{errors.template}</p>}
        </div>

        <div className="flex items-center gap-2.5">
          <button
            role="switch"
            aria-checked={form.enabled}
            aria-label="启用快捷指令"
            onClick={() => patch("enabled", !form.enabled)}
            className={`relative inline-flex h-5 w-9 shrink-0 rounded-full transition-colors ${
              form.enabled
                ? "bg-[var(--color-accent)]"
                : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
            }`}
          >
            <span
              className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-all ${
                form.enabled ? "translate-x-4.5" : "translate-x-0.5"
              }`}
            />
          </button>
          <span className="text-13 text-[var(--color-text-secondary)]">
            启用（停用后不出现在输入区候选）
          </span>
        </div>

        {saveError && (
          <p className="rounded-sm bg-[var(--color-error-subtle)] px-3 py-2 text-xs text-[var(--color-error)]">
            {saveError}
          </p>
        )}

        {saving && (
          <div className="flex items-center gap-1.5 text-xs text-[var(--color-text-tertiary)]">
            <Loader2 size={12} className="animate-spin" />
            正在保存…
          </div>
        )}
      </div>
    </Modal>
  );
}
