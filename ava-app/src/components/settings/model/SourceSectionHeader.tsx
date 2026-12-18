// 「内置 / 自定义」来源分区头（设计文档 §5.1）：可折叠 + 模型计数徽章。
// 分区是展示态聚合，不是实体——P0 按 flatten 记录的 source 聚合，P1 起按 models[].provider_name 聚合。
// 整体为 button，保证键盘可达（Enter / Space 折叠）。
import { ChevronDown } from "lucide-react";

interface SourceSectionHeaderProps {
  title: string;
  count: number;
  collapsed: boolean;
  onToggle: () => void;
  hint?: string;
}

export function SourceSectionHeader({ title, count, collapsed, onToggle, hint }: SourceSectionHeaderProps) {
  return (
    <button
      type="button"
      onClick={onToggle}
      aria-expanded={!collapsed}
      className="flex w-full cursor-pointer select-none items-center gap-2 rounded-md px-1 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)] theme-transition"
    >
      <ChevronDown
        size={14}
        className={`shrink-0 text-[var(--color-text-tertiary)] transition-transform duration-[var(--duration-normal)] ${collapsed ? "-rotate-90" : ""}`}
      />
      <span className="text-xs font-bold uppercase tracking-wider text-[var(--color-text-secondary)]">{title}</span>
      <span className="rounded-full bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-tertiary)]">
        {count}
      </span>
      {hint && <span className="truncate text-11 font-medium text-[var(--color-text-quaternary)]">{hint}</span>}
    </button>
  );
}
