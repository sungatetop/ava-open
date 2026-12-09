// 全局唯一的模型选择器（设计文档 §5.1 组件清单 / 实施计划 P0-d）：
// - ModelPicker       独立下拉（触发按钮 + 搜索 + 平铺列表 + 键盘导航），设置页默认模型、
//                     编排节点模型字段等场景直接使用；
// - ModelPickerPanel  可嵌入的面板内容（搜索 + 平铺列表），供 MessageInput 等自带
//                     浮层骨架（双 pane / 自定义触发器）的场景复用同一份列表实现。
// 平铺列表不按供应商分组、按连接名（`provider:model`）排序；搜索命中 displayName / modelId；
// 选中值统一 `provider:model`（catalog store 的 ModelRecordDTO.id，经 buildModelId 构造）。
import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, Search } from "lucide-react";
import type { ModelRecordDTO } from "../../../types/models";
import { useModelCatalogStore } from "../../../store/modelCatalogStore";
import { PopoverPanel } from "../../common/PopoverPanel";

export interface ModelPickerPanelProps {
  /** 当前值（`provider:model`）。 */
  value: string;
  onSelect: (id: string) => void;
  /** 过滤谓词（如仅对话类 `(m) => m.kind === "chat"`）；缺省全量。 */
  filter?: (m: ModelRecordDTO) => boolean;
  /** 搜索框与列表之间的附加行（如 MessageInput 的「推理等级」入口）。 */
  header?: React.ReactNode;
  /** 列表为空（目录无模型）时的文案。 */
  emptyHint?: string;
  onEscape?: () => void;
}

/** 搜索框 + 平铺模型列表（键盘 ↑↓ 移动高亮、Enter 确认）。 */
export function ModelPickerPanel({ value, onSelect, filter, header, emptyHint = "暂无模型", onEscape }: ModelPickerPanelProps) {
  const ensured = useModelCatalogStore((s) => s.ensured);
  const catalogModels = useModelCatalogStore((s) => s.models);
  const [search, setSearch] = useState("");
  const [hl, setHl] = useState(0);
  const hlRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    void ensured();
  }, [ensured]);

  // 平铺列表：按连接名排序（不按供应商分组，设计文档 §5.1）。
  const list = useMemo(() => {
    const base = filter ? catalogModels.filter(filter) : catalogModels;
    return [...base].sort((a, b) => a.id.localeCompare(b.id));
  }, [catalogModels, filter]);

  const q = search.trim().toLowerCase();
  const filtered = useMemo(
    () => (q ? list.filter((m) => m.modelId.toLowerCase().includes(q) || m.displayName.toLowerCase().includes(q)) : list),
    [list, q],
  );

  // 搜索变化重置高亮；高亮行滚动进可视区。
  useEffect(() => {
    setHl(0);
  }, [search]);
  useEffect(() => {
    hlRef.current?.scrollIntoView({ block: "nearest" });
  }, [hl]);

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setHl((h) => Math.min(h + 1, Math.max(filtered.length - 1, 0)));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setHl((h) => Math.max(h - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      const m = filtered[hl];
      if (m) onSelect(m.id);
    } else if (e.key === "Escape") {
      e.stopPropagation();
      onEscape?.();
    }
  };

  return (
    <>
      <div className="px-2.5 pb-1.5">
        <div className="relative">
          <Search size={12} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]" />
          <input
            autoFocus
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder="搜索模型 / 展示名..."
            className="w-full rounded-sm bg-[var(--color-bg-input)] py-1.5 pl-8 pr-2.5 text-11 font-medium text-[var(--color-text-primary)] outline-none transition-colors focus:bg-[var(--color-bg-hover)]"
          />
        </div>
      </div>
      {header}
      <div className="max-h-64 overflow-y-auto custom-scrollbar">
        {catalogModels.length === 0 && (
          <div className="px-3 py-2 text-11 text-[var(--color-text-tertiary)]">{emptyHint}</div>
        )}
        {catalogModels.length > 0 && filtered.length === 0 && (
          <div className="px-3 py-2 text-11 text-[var(--color-text-tertiary)]">没有匹配的模型</div>
        )}
        {filtered.map((m, i) => (
          <button
            key={m.id}
            ref={i === hl ? hlRef : undefined}
            onMouseEnter={() => setHl(i)}
            onClick={() => onSelect(m.id)}
            className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors ${
              value === m.id || i === hl
                ? value === m.id
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "bg-[var(--color-bg-hover)] text-[var(--color-text-primary)]"
                : "text-[var(--color-text-primary)]"
            }`}
          >
            <span className="truncate">
              <span className="font-semibold">{m.displayName}</span>
              {/* 平台内置模型不暴露来源信息：model_id 可能携带上游端点前缀，仅展示 display_name */}
              {m.source !== "builtin" && m.displayName !== m.modelId && (
                <span className="ml-1 font-mono text-11 text-[var(--color-text-tertiary)]">{m.modelId}</span>
              )}
            </span>
            <span className="ml-auto shrink-0 text-10 font-medium text-[var(--color-text-quaternary)]">{m.providerName}</span>
          </button>
        ))}
      </div>
    </>
  );
}

export interface ModelPickerProps {
  value: string;
  onChange: (id: string) => void;
  filter?: (m: ModelRecordDTO) => boolean;
  placeholder?: string;
  disabled?: boolean;
  /** 允许清空（编排节点「默认模型」空值语义）；清空行固定在列表顶部。 */
  allowEmpty?: boolean;
  emptyLabel?: string;
  /** 浮层弹出方向。 */
  dir?: "up" | "down";
  /** 覆盖触发按钮样式（编排面板紧凑场景传入 controlCls 同款）。 */
  buttonClassName?: string;
}

const DEFAULT_BUTTON_CLS =
  "flex w-full cursor-pointer items-center gap-2 field px-4 py-3 text-sm font-medium text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]";

/** 独立模型下拉：触发按钮 + ModelPickerPanel 浮层（点击外部 / Esc 关闭）。 */
export function ModelPicker({
  value,
  onChange,
  filter,
  placeholder = "选择模型",
  disabled,
  allowEmpty = false,
  emptyLabel = "默认模型",
  dir = "down",
  buttonClassName,
}: ModelPickerProps) {
  const [open, setOpen] = useState(false);
  const catalogModels = useModelCatalogStore((s) => s.models);
  const current = value ? catalogModels.find((m) => m.id === value) ?? null : null;

  const close = () => setOpen(false);
  const pick = (id: string) => {
    onChange(id);
    close();
  };

  return (
    <div className="relative">
      <button
        type="button"
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        className={
          (buttonClassName ?? DEFAULT_BUTTON_CLS) +
          (disabled ? " cursor-not-allowed opacity-50" : " cursor-pointer")
        }
      >
        <span className="truncate">{current ? current.displayName : value || (allowEmpty ? emptyLabel : placeholder)}</span>
        {current && (
          <span className="shrink-0 text-11 font-medium text-[var(--color-text-tertiary)]">{current.providerName}</span>
        )}
        <ChevronDown size={16} className="ml-auto shrink-0 text-[var(--color-text-tertiary)]" />
      </button>
      {open && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={close} />
      )}
      <PopoverPanel
        open={open}
        dir={dir}
        className={`absolute left-0 ${
          dir === "up" ? "bottom-[calc(100%+6px)]" : "top-[calc(100%+6px)]"
        } z-[var(--z-dropdown)] w-full min-w-64 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition`}
      >
        {allowEmpty && (
          <button
            type="button"
            onClick={() => pick("")}
            className={`mx-1.5 mb-1 flex w-[calc(100%-0.75rem)] items-center gap-2 rounded-sm px-2 py-1.5 text-left text-12 transition-colors ${
              value === ""
                ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            <span className="font-semibold">{emptyLabel}</span>
          </button>
        )}
        <ModelPickerPanel value={value} onSelect={pick} filter={filter} onEscape={close} />
      </PopoverPanel>
    </div>
  );
}
