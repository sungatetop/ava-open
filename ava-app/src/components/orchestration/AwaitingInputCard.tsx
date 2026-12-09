// HITL 待填表单卡片：human_input 节点暂停时内联停靠在画布底部（非全局弹窗）。
// 表单按字段类型渲染 paragraph 多行文本 / select 单选；前端必填预校验，提交经
// store.submitHumanInput 调用后端回填节点输出并触发增量续跑（校验失败内联报错）。

import { useState } from "react";
import { ClipboardEdit, Loader2 } from "lucide-react";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import type { HumanField } from "../../types/orchestration";

const inputCls =
  "w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

export function AwaitingInputCard({ nodeLabel }: { nodeLabel: string }) {
  const awaiting = useOrchestrationStore((s) => s.awaitingInput);
  const sessionId = useOrchestrationStore((s) => s.currentSession?.id);
  const submitHumanInput = useOrchestrationStore((s) => s.submitHumanInput);
  const [values, setValues] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  if (!awaiting || !sessionId) return null;
  const fields: HumanField[] = awaiting.fields ?? [];

  const setValue = (key: string, v: string) => setValues((prev) => ({ ...prev, [key]: v }));

  const handleSubmit = async () => {
    if (submitting) return;
    const missing = fields.find(
      (f) => f.required && !(values[f.key] ?? f.default ?? "").trim(),
    );
    if (missing) {
      setError(`字段「${missing.label || missing.key}」必填`);
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      await submitHumanInput(sessionId, values);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="absolute bottom-4 left-1/2 z-10 w-[420px] max-w-[calc(100%-2rem)] -translate-x-1/2 rounded-xl border border-[var(--color-warning)]/50 bg-[var(--color-bg-settings-card)] shadow-sm">
      {/* 头部：节点 + 状态 */}
      <div className="flex items-center gap-2 border-b border-[var(--color-border-subtle)] px-3.5 py-2.5">
        <div className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-[var(--color-warning-subtle)] text-[var(--color-warning)]">
          <ClipboardEdit size={13} />
        </div>
        <span className="min-w-0 flex-1 truncate text-12 font-semibold text-[var(--color-text-primary)]">
          {nodeLabel}
        </span>
        <span className="shrink-0 rounded-full bg-[var(--color-warning-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-warning)]">
          等待输入
        </span>
      </div>

      {/* 提示文本 + 表单 */}
      <div className="space-y-2.5 px-3.5 py-3">
        {awaiting.prompt && (
          <p className="whitespace-pre-wrap text-12 text-[var(--color-text-secondary)]">
            {awaiting.prompt}
          </p>
        )}
        {fields.length === 0 && (
          <p className="text-11 text-[var(--color-text-tertiary)]">此节点未定义表单字段。</p>
        )}
        {fields.map((f) => (
          <div key={f.key}>
            <label className="mb-1 flex items-center gap-1 text-11 font-semibold text-[var(--color-text-secondary)]">
              {f.label || f.key}
              {f.required && <span className="text-[var(--color-error)]">*</span>}
            </label>
            {f.field_type === "select" ? (
              <select
                value={values[f.key] ?? f.default ?? ""}
                onChange={(e) => setValue(f.key, e.target.value)}
                className={inputCls}
              >
                <option value="">请选择</option>
                {(f.options ?? []).map((opt) => (
                  <option key={opt} value={opt}>
                    {opt}
                  </option>
                ))}
              </select>
            ) : (
              <textarea
                value={values[f.key] ?? f.default ?? ""}
                onChange={(e) => setValue(f.key, e.target.value)}
                rows={3}
                placeholder={`请输入${f.label || f.key}`}
                className={`${inputCls} resize-y`}
              />
            )}
          </div>
        ))}

        {error && (
          <p className="text-11 text-[var(--color-error)]">{error}</p>
        )}
      </div>

      {/* 操作区 */}
      <div className="flex items-center justify-end border-t border-[var(--color-border-subtle)] px-3.5 py-2.5">
        <button
          onClick={() => void handleSubmit()}
          disabled={submitting}
          className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3.5 py-1.5 text-12 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
        >
          {submitting && <Loader2 size={12} className="animate-spin" />}
          提交并继续
        </button>
      </div>
    </div>
  );
}
