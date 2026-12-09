// 多选下拉（Feishu 式轻量）：触发器显示已选摘要，面板为可搜索勾选列表。
// - 支持自定义值：搜索框输入未登记名回车添加（工具白名单可能含 MCP 动态工具名）；
// - 多实例互斥：同屏多个下拉同时只开一个（模块级开启回调表）；
// - inside 画布使用安全：nodrag/nopan，事件不冒泡到节点/画布。

import { memo, useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, X } from "lucide-react";
import { Tooltip } from "./Tooltip";

export interface SelectOption {
  value: string;
  /** 展示名（缺省用 value）；如工具中文名。 */
  label?: string;
}

interface MultiSelectDropdownProps {
  values: string[];
  options: SelectOption[];
  placeholder?: string;
  disabled?: boolean;
  /** 空选时回调 undefined（清除 config 字段）。 */
  onChange: (next: string[] | undefined) => void;
  /** 选项为空时的占位提示。 */
  emptyText?: string;
}

// 同屏互斥：任一下拉展开时关闭其余实例。
const openClosers = new Set<() => void>();

const triggerCls =
  "nodrag nopan flex w-full items-center gap-1 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2 py-1 text-left text-11 text-[var(--color-text-primary)] outline-none transition-colors hover:bg-[var(--color-bg-hover)] focus:border-[var(--color-border-focus)] disabled:cursor-not-allowed disabled:opacity-50";

export const MultiSelectDropdown = memo(function MultiSelectDropdown({
  values,
  options,
  placeholder = "点击选择…",
  disabled = false,
  onChange,
  emptyText = "暂无可选项",
}: MultiSelectDropdownProps) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const rootRef = useRef<HTMLDivElement | null>(null);

  const labelOf = (v: string) => options.find((o) => o.value === v)?.label ?? v;
  const summary =
    values.length === 0
      ? ""
      : values.length <= 2
        ? values.map(labelOf).join("、")
        : `${values.slice(0, 2).map(labelOf).join("、")} +${values.length - 2}`;

  // 外点关闭 + Esc 关闭（open 期间挂监听）。
  // mousedown 用捕获阶段：节点内嵌配置区会 stopPropagation，冒泡阶段监听会被吞掉，
  // 导致点击其他节点配置时本下拉不关闭。
  useEffect(() => {
    if (!open) return;
    const onDocMouseDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDocMouseDown, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocMouseDown, true);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  // 互斥注册：本实例展开时关闭其他实例。
  useEffect(() => {
    if (!open) return;
    const closeMe = () => setOpen(false);
    openClosers.forEach((closer) => closer !== closeMe && closer());
    openClosers.add(closeMe);
    return () => {
      openClosers.delete(closeMe);
    };
  }, [open]);

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return options;
    return options.filter(
      (o) => o.value.toLowerCase().includes(q) || (o.label ?? "").toLowerCase().includes(q),
    );
  }, [filter, options]);

  // 自定义值：过滤词非空且不在选项/已选中（工具白名单可含动态工具名）。
  const canAddCustom =
    filter.trim().length > 0 &&
    !options.some((o) => o.value === filter.trim()) &&
    !values.includes(filter.trim());

  const toggle = (v: string) => {
    const next = values.includes(v) ? values.filter((x) => x !== v) : [...values, v];
    onChange(next.length > 0 ? next : undefined);
  };

  return (
    <div ref={rootRef} className="relative">
      <Tooltip content={summary || placeholder} variant="multiline" side="top" wrapperClassName="block w-full">
        <button
          type="button"
          disabled={disabled}
          onClick={(e) => {
            e.stopPropagation();
            setOpen((v) => !v);
            if (!open) setFilter("");
          }}
          onMouseDown={(e) => e.stopPropagation()}
          className={`${triggerCls} ${open ? "border-[var(--color-accent)]/50" : ""}`}
        >
          <span className="min-w-0 flex-1 truncate">
            {summary || <span className="text-[var(--color-text-tertiary)]">{placeholder}</span>}
          </span>
          <ChevronDown
            size={11}
            className={`shrink-0 text-[var(--color-text-tertiary)] transition-transform ${open ? "rotate-180" : ""}`}
          />
        </button>
      </Tooltip>

      {open && (
        <div
          className="absolute left-0 right-0 z-30 mt-1 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)] shadow-md"
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => e.stopPropagation()}
        >
          <div className="flex items-center gap-1 border-b border-[var(--color-border-subtle)] px-2 py-1">
            <input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              onKeyDown={(e) => {
                // 回车快捷添加自定义值（与文档注释约定一致）。
                if (e.key === "Enter" && canAddCustom) {
                  e.stopPropagation();
                  onChange([...values, filter.trim()]);
                  setFilter("");
                }
              }}
              placeholder="搜索或输入自定义值…"
              className="min-w-0 flex-1 border-none bg-transparent text-11 text-[var(--color-text-primary)] outline-none"
            />
            {values.length > 0 && (
              <Tooltip content="清空已选" side="top">
                <button
                  type="button"
                  onClick={() => onChange(undefined)}
                  aria-label="清空已选"
                  className="shrink-0 text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                >
                  清空
                </button>
              </Tooltip>
            )}
          </div>
          <div className="max-h-44 overflow-y-auto py-1">
            {canAddCustom && (
              <button
                type="button"
                onClick={() => {
                  onChange([...values, filter.trim()]);
                  setFilter("");
                }}
                className="flex w-full items-center gap-1.5 px-2 py-1 text-left text-11 text-[var(--color-info)] hover:bg-[var(--color-bg-hover)]"
              >
                <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-sm border border-current">
                  +
                </span>
                <span className="truncate">添加自定义「{filter.trim()}」</span>
              </button>
            )}
            {filtered.length === 0 && !canAddCustom && (
              <p className="px-2 py-1.5 text-11 text-[var(--color-text-tertiary)]">{emptyText}</p>
            )}
            {filtered.map((o) => {
              const checked = values.includes(o.value);
              return (
                <button
                  key={o.value}
                  type="button"
                  onClick={() => toggle(o.value)}
                  className={`flex w-full items-center gap-1.5 px-2 py-1 text-left text-11 transition-colors hover:bg-[var(--color-bg-hover)] ${
                    checked ? "text-[var(--color-accent)]" : "text-[var(--color-text-secondary)]"
                  }`}
                >
                  <span
                    className={`flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-sm border ${
                      checked
                        ? "border-[var(--color-accent)] bg-[var(--color-accent)] text-white"
                        : "border-[var(--color-border-default)]"
                    }`}
                  >
                    {checked && <Check size={9} strokeWidth={3} />}
                  </span>
                  <span className="min-w-0 flex-1 truncate">{o.label ?? o.value}</span>
                  {o.label && o.label !== o.value && (
                    <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">
                      {o.value}
                    </span>
                  )}
                </button>
              );
            })}
            {/* 已选自定义值（不在选项列表中）追加渲染，保证可见可取消。 */}
            {values
              .filter(
                (v) =>
                  !options.some((o) => o.value === v) &&
                  (filter.trim() === "" || v.toLowerCase().includes(filter.trim().toLowerCase())),
              )
              .map((v) => (
                <button
                  key={`__custom__${v}`}
                  type="button"
                  onClick={() => toggle(v)}
                  className="flex w-full items-center gap-1.5 px-2 py-1 text-left text-11 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                >
                  <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-sm border border-[var(--color-accent)] bg-[var(--color-accent)] text-white">
                    <Check size={9} strokeWidth={3} />
                  </span>
                  <span className="min-w-0 flex-1 truncate">{v}</span>
                  <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">自定义</span>
                </button>
              ))}
          </div>
        </div>
      )}
    </div>
  );
});

/** 已选值标签行（触发器下方摘要；无需可省略）。 */
export function SelectedChips({
  values,
  options,
  onRemove,
}: {
  values: string[];
  options: SelectOption[];
  onRemove: (next: string[] | undefined) => void;
}) {
  if (values.length === 0) return null;
  return (
    <div className="flex flex-wrap gap-1">
      {values.map((v) => (
        <span
          key={v}
          className="flex items-center gap-0.5 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)]"
        >
          <span className="truncate">{options.find((o) => o.value === v)?.label ?? v}</span>
          <Tooltip content="移除" side="top">
            <button
              type="button"
              onClick={() => onRemove(values.filter((x) => x !== v).length > 0 ? values.filter((x) => x !== v) : undefined)}
              aria-label="移除"
              className="text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            >
              <X size={9} />
            </button>
          </Tooltip>
        </span>
      ))}
    </div>
  );
}
