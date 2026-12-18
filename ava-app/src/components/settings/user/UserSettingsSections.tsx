// 个人中心（UserSettings）展示子组件（纯移动自 UserSettings.tsx，逻辑不变）。
// 分区卡标题 / 卡片外壳 / 分段选择，均为无状态纯展示件。

import { LABEL_CLS } from "./userSettingsMeta";

/** 设置分区卡标题：icon + 标题 + 可选右侧说明胶囊（全卡统一模式）。 */
export function SectionHeader({
  icon,
  title,
  hint,
}: {
  icon: React.ReactNode;
  title: string;
  hint?: string;
}) {
  return (
    <div className="mb-4 flex items-center gap-2">
      <h4 className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
        {icon}
        {title}
      </h4>
      {hint && (
        <span className="ml-auto rounded-full bg-[var(--color-bg-active)] px-2 py-px text-11 font-medium text-[var(--color-text-quaternary)]">
          {hint}
        </span>
      )}
    </div>
  );
}

/** 卡片外壳：surface-card（radius-lg + border-subtle，对齐统一卡片语言）。 */
export function Section({ children }: { children: React.ReactNode }) {
  return (
    <section className="surface-card p-5">
      {children}
    </section>
  );
}

/** 分段选择：替代原生 select（即时生效偏好项）。 */
export function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <div>
      <label className={LABEL_CLS}>{label}</label>
      <div className="flex gap-0.5 rounded-sm bg-[var(--color-bg-active)] p-0.5">
        {options.map((o) => (
          <button
            key={o.value}
            type="button"
            onClick={() => onChange(o.value)}
            className={`h-7 flex-1 truncate rounded-sm px-2 text-12 transition-colors ${
              value === o.value
                ? "bg-[var(--color-bg-panel)] font-semibold text-[var(--color-text-primary)] shadow-[0_1px_3px_rgba(0,0,0,0.10)]"
                : "font-medium text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            {o.label}
          </button>
        ))}
      </div>
    </div>
  );
}
