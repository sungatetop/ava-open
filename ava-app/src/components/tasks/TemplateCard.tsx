import {
  BookOpen,
  CalendarClock,
  Code2,
  FileText,
  ListChecks,
  MoonStar,
  Newspaper,
  Plus,
  ShieldCheck,
} from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { TaskTemplate } from "../../constants/taskTemplates";
import { cronTooltip, describeCron, toneTileStyle } from "./taskShared";

/**
 * 模板分类 → 图标与语义 tone（对齐统一卡片语言：tone-subtle 底 + tone 色图标）。
 * tone 走 inline style 注入 CSS 变量——Tailwind v4 扫描器无法提取插值类名。
 */
const CATEGORY_STYLE: Record<string, { icon: React.ReactNode; tone: string }> = {
  汇报: { icon: <FileText size={17} />, tone: "blue" },
  资讯: { icon: <Newspaper size={17} />, tone: "cyan" },
  开发: { icon: <Code2 size={17} />, tone: "violet" },
  效率: { icon: <ListChecks size={17} />, tone: "green" },
  安全: { icon: <ShieldCheck size={17} />, tone: "rose" },
  文档: { icon: <BookOpen size={17} />, tone: "amber" },
  自主: { icon: <MoonStar size={17} />, tone: "violet" },
};

/** 预设模板卡片：统一卡片语言（tone tile + 整卡可点 + hover 淡入「使用」）。 */
export function TemplateCard({
  template,
  onUse,
}: {
  template: TaskTemplate;
  onUse: () => void;
}) {
  const style = CATEGORY_STYLE[template.category] ?? { icon: <CalendarClock size={17} />, tone: "blue" };
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onUse}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onUse();
        }
      }}
      className="group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40"
    >
      <div className="flex items-start gap-2.5">
        <div
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={toneTileStyle(style.tone)}
        >
          {style.icon}
        </div>
        <div className="flex min-w-0 flex-1 items-center gap-1.5 pt-1.5">
          <span className="min-w-0 whitespace-normal text-sm font-semibold text-[var(--color-text-primary)]">
            {template.name}
          </span>
          <span
            className="shrink-0 rounded-full px-2 py-px text-10 font-semibold"
            style={toneTileStyle(style.tone)}
          >
            {template.category}
          </span>
        </div>
      </div>
      <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {template.description}
      </p>
      <div className="rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2.5">
        <p className="line-clamp-2 text-12 leading-relaxed text-[var(--color-text-secondary)]">
          {template.prompt}
        </p>
      </div>
      <div className="mt-auto flex items-center gap-2 border-t border-[var(--color-border-subtle)] pt-2.5">
        {/* UX 报告 V5：卡片展示人类可读调度描述，tooltip 保留原始 CRON 表达式 */}
        <Tooltip content={cronTooltip(template.cron)} variant="multiline" wrapperClassName="block min-w-0">
          <span className="block truncate text-11 text-[var(--color-text-quaternary)]">
            {describeCron(template.cron)}
          </span>
        </Tooltip>
        <button
          onClick={(e) => {
            e.stopPropagation();
            onUse();
          }}
          className="ml-auto inline-flex h-6 shrink-0 translate-x-0.5 items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] opacity-0 transition-all hover:bg-[var(--color-accent-hover)] group-hover:translate-x-0 group-hover:opacity-100 group-focus-within:translate-x-0 group-focus-within:opacity-100"
        >
          <Plus size={11} /> 使用模板
        </button>
      </div>
    </div>
  );
}
