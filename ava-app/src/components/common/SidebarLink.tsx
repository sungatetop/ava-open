import React from "react";
import { Tooltip } from "./Tooltip";

interface SidebarLinkProps {
  icon: React.ReactNode;
  label: string;
  active?: boolean;
  onClick: () => void;
  title?: string;
  className?: string;
}

export function SidebarLink({ icon, label, active = false, onClick, title, className = "" }: SidebarLinkProps) {
  const text = title || label;
  const button = (
    <button
      onClick={onClick}
      aria-label={text}
      className={`w-full flex items-center gap-2.5 px-2 py-1 rounded-md text-13 font-medium transition-colors border ${
        active
          ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)] border-[var(--color-accent-muted)]"
          : className || "text-[var(--sidebar-strong)]/90 border-transparent hover:bg-[var(--sidebar-hover-bg)] hover:text-[var(--sidebar-strong)]"
      } ${!label ? "justify-center px-2" : ""}`}
    >
      <div className={`shrink-0 ${active ? "text-[var(--color-accent)]" : "text-[var(--sidebar-soft-text)]"}`}>
        {icon}
      </div>
      <span className="truncate">{label}</span>
    </button>
  );
  // 折叠态只剩图标，文案改由统一 Tooltip 承担（原生 title 会被侧栏 overflow 裁切且样式不一致）。
  return label ? button : <Tooltip content={text} side="right">{button}</Tooltip>;
}
