// 工作面板 Tab 栏：标题 + 数量徽章（对齐 TurnSummary 徽章样式）。
import { Globe, Package } from "lucide-react";
import { WorkPanelTab } from "../../../store/workPanelStore";

interface WorkTabBarProps {
  activeTab: WorkPanelTab;
  counts: { links: number; generated: number };
  onChange: (tab: WorkPanelTab) => void;
}

const TABS: { key: WorkPanelTab; label: string; icon: React.ReactNode }[] = [
  { key: "links", label: "链接", icon: <Globe size={13} /> },
  { key: "generated", label: "产物", icon: <Package size={13} /> },
];

export function WorkTabBar({ activeTab, counts, onChange }: WorkTabBarProps) {
  return (
    <div className="flex items-center gap-0.5 border-b border-[var(--color-border-default)] px-2">
      {TABS.map((t) => {
        const active = activeTab === t.key;
        const count = counts[t.key];
        return (
          <button
            key={t.key}
            type="button"
            onClick={() => onChange(t.key)}
            className={`flex h-9 flex-1 items-center justify-center gap-1.5 rounded-t-sm text-12 font-medium transition-colors ${
              active
                ? "border-b-2 border-b-[var(--color-accent)] text-[var(--color-accent)]"
                : "border-b-2 border-b-transparent text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
            }`}
          >
            {t.icon}
            <span>{t.label}</span>
            {count > 0 && (
              <span
                className={`px-1 py-px text-11 font-semibold leading-none rounded-full ${
                  active
                    ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                    : "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]"
                }`}
              >
                {count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
