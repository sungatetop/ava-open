// 模板编辑器：{{...}} 变量引用高亮预览 + 可编辑 textarea，配合 VariablePicker 插入变量。
// 用于 Agent prompt / HTTP url / 文本模板等支持 {{{{引用}}}} 的字段。

import { useMemo } from "react";
import { X } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";

interface PromptEditorProps {
  value: string;
  onChange: (next: string) => void;
  rows?: number;
  placeholder?: string;
  /** 移除某段引用后回调（把该引用从文本中删掉）。 */
  onRemoveRef?: (ref: string) => void;
  /** 外部持有 textarea 引用（供 VariablePicker 在光标处插入引用，对齐 Dify）。 */
  textareaRef?: React.RefObject<HTMLTextAreaElement | null>;
}

/** 解析文本中的 {{...}} 引用块。 */
function parseRefs(text: string): { text: string; ref: string | null }[] {
  const parts: { text: string; ref: string | null }[] = [];
  const regex = /\{\{([^{}]+)\}\}/g;
  let lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = regex.exec(text)) !== null) {
    if (m.index > lastIndex) parts.push({ text: text.slice(lastIndex, m.index), ref: null });
    parts.push({ text: m[0], ref: m[1].trim() });
    lastIndex = m.index + m[0].length;
  }
  if (lastIndex < text.length) parts.push({ text: text.slice(lastIndex), ref: null });
  return parts;
}

export function PromptEditor({ value, onChange, rows = 5, placeholder, onRemoveRef, textareaRef }: PromptEditorProps) {
  const parts = useMemo(() => parseRefs(value), [value]);

  const removeRef = (ref: string) => {
    if (!onRemoveRef) return;
    onChange(value.replace(ref, "").replace(/\s+/g, " ").trim());
  };

  return (
    <div className="w-full space-y-1.5">
      {/* 高亮预览（只读） */}
      {value.trim() !== "" && (
        <div className="max-h-24 overflow-y-auto whitespace-pre-wrap break-words rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 leading-relaxed text-[var(--color-text-secondary)]">
          {parts.map((p, i) =>
            p.ref ? (
              <span
                key={i}
                className="group relative mx-0.5 inline-flex items-center gap-0.5 rounded bg-[var(--color-accent-subtle)] px-1 py-0.5 text-11 font-semibold text-[var(--color-accent)]"
              >
                <Tooltip content={`变量引用：${p.ref}`} variant="multiline">
                  <span>{p.ref}</span>
                </Tooltip>
                {onRemoveRef && (
                  <Tooltip content="移除引用">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        removeRef(p.text);
                      }}
                      aria-label="移除引用"
                      className="hidden rounded p-px text-[var(--color-accent)] hover:bg-[var(--color-bg-hover)] group-hover:block"
                    >
                      <X size={9} />
                    </button>
                  </Tooltip>
                )}
              </span>
            ) : (
              <span key={i}>{p.text}</span>
            ),
          )}
        </div>
      )}
      <textarea
        ref={textareaRef}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        rows={rows}
        placeholder={placeholder}
        className="w-full resize-y rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
      />
    </div>
  );
}
