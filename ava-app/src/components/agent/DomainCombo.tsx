import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown } from "lucide-react";

/** 领域选项（名称 + 引用计数，由智能体列表归纳，与筛选 chips 同源）。 */
export interface DomainOption {
  name: string;
  count: number;
}

/** 领域组合框：下拉选择 + 自填。聚焦/点击箭头展开，输入实时过滤；
 *  输入未匹配项即作为新领域（保存后自动进入 chips 与下拉选项）。 */
export function DomainCombo({
  value,
  options,
  onChange,
  placeholder = "选择或输入，如：软件开发",
}: {
  value: string | null;
  options: DomainOption[];
  onChange: (domain: string | null) => void;
  placeholder?: string;
}) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState(value ?? "");
  const boxRef = useRef<HTMLDivElement>(null);

  // 外部值变化（进入编辑初始化 / 保存后回显）时同步输入框
  useEffect(() => {
    setText(value ?? "");
  }, [value]);

  // 点击外部收起
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!boxRef.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);

  const q = text.trim().toLowerCase();
  const filtered = q ? options.filter((d) => d.name.toLowerCase().includes(q)) : options;
  const current = text.trim();

  return (
    <div
      ref={boxRef}
      className="relative"
      // Escape 分层第一层：仅收起下拉，不退出编辑态/关弹窗
      onKeyDown={(e) => {
        if (e.key === "Escape" && open) {
          e.stopPropagation();
          setOpen(false);
        }
      }}
    >
      <div className="relative">
        <input
          value={text}
          onChange={(e) => {
            setText(e.target.value);
            onChange(e.target.value.trim() || null);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          placeholder={placeholder}
          className="w-full field-sm py-1.5 pl-3 pr-8 text-13 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-quaternary)] focus:border-[var(--color-border-focus)]"
        />
        <button
          type="button"
          tabIndex={-1}
          aria-label="展开领域列表"
          onClick={() => setOpen((o) => !o)}
          className="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
        >
          <ChevronDown size={14} />
        </button>
      </div>
      {open && (
        <div className="absolute z-20 mt-1 max-h-56 w-full overflow-y-auto rounded-md bg-[var(--color-bg-panel)] p-1 shadow-[var(--shadow-xl)]">
          {filtered.map((d) => (
            <button
              key={d.name}
              type="button"
              onClick={() => {
                setText(d.name);
                onChange(d.name);
                setOpen(false);
              }}
              className={`flex w-full items-center gap-2 rounded-xs px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] ${
                d.name === current ? "bg-[var(--color-accent-subtle)] font-[var(--weight-semibold)]" : ""
              }`}
            >
              <span className="flex-1 truncate text-left">{d.name}</span>
              {d.name === current ? (
                <Check size={13} className="shrink-0 text-[var(--color-accent)]" />
              ) : (
                <span className="shrink-0 text-11 text-[var(--color-text-quaternary)]">{d.count} 个</span>
              )}
            </button>
          ))}
          {filtered.length === 0 && (
            <div className="px-2.5 py-2 text-center text-12 text-[var(--color-text-quaternary)]">
              无匹配领域，回车或保存即使用「{current || "…"}」
            </div>
          )}
        </div>
      )}
    </div>
  );
}
