import { useState } from "react";
import { MoreHorizontal } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";

export interface ChannelMenuItem {
  label: string;
  icon: React.ReactNode;
  /** 危险操作（红色，如移除账号）。 */
  danger?: boolean;
  disabled?: boolean;
  onSelect: () => void;
}

interface ChannelCardProps {
  label: string;
  icon: React.ReactNode;
  /** 行尾状态文案（如「已连接 · 运行中」）；未连接时不显示，由连接按钮表达。 */
  statusText?: string;
  /** 名称下方的副文案：账号 ID 或引导描述。 */
  subtitle: string;
  /** 副文案使用等宽字体（账号 ID 场景）。 */
  subtitleMono?: boolean;
  /** 行尾操作：连接按钮或账号菜单。 */
  action?: React.ReactNode;
  children?: React.ReactNode;
}

/** 连接按钮（对齐参考稿「去绑定」的浅灰克制样式）。 */
export const CHANNEL_CONNECT_BUTTON_CLASS =
  "rounded-lg bg-[var(--color-bg-settings-soft)] px-4 py-1.5 text-sm font-medium text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings)]";

const MENU_ITEM_CLASS =
  "flex w-full items-center gap-2 px-3 py-2 text-xs font-medium transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:cursor-not-allowed disabled:opacity-40";

/** 渠道行：对齐参考稿风格（品牌 logo + 名称/副文案，行尾状态 + 单一操作入口），外层容器由调用方提供。 */
export function ChannelCard({
  label,
  icon,
  statusText,
  subtitle,
  subtitleMono,
  action,
  children,
}: ChannelCardProps) {
  return (
    <div className="flex items-center justify-between gap-3 px-5 py-4">
      <div className="flex min-w-0 items-center gap-3">
        <div className="flex h-7 w-7 shrink-0 items-center justify-center">{icon}</div>
        <div className="flex min-w-0 flex-col gap-0.5">
          <span className="text-sm font-semibold text-[var(--color-text-primary)]">{label}</span>
          <span
            className={`min-w-0 truncate text-xs text-[var(--color-text-tertiary)] ${
              subtitleMono ? "font-mono" : ""
            }`}
          >
            {subtitle}
          </span>
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {statusText ? (
          <span className="text-xs text-[var(--color-text-tertiary)]">{statusText}</span>
        ) : null}
        {action}
      </div>
      {children}
    </div>
  );
}

/** 渠道账号菜单：⋯ 触发的下拉操作列表（测试/启停/重新授权/移除等）。 */
export function ChannelMenu({ items }: { items: ChannelMenuItem[] }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="relative flex items-center">
      <button
        onClick={() => setOpen((v) => !v)}
        aria-label="账号管理菜单"
        className="flex h-8 w-8 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-settings)] hover:text-[var(--color-text-primary)]"
      >
        <MoreHorizontal size={16} />
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onClick={() => setOpen(false)} />
          <div className="absolute right-0 top-9 z-50 w-36 overflow-hidden rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)] py-1 shadow-lg">
            {items.map((item) => (
              <button
                key={item.label}
                onClick={() => {
                  setOpen(false);
                  item.onSelect();
                }}
                disabled={item.disabled}
                className={`${MENU_ITEM_CLASS} ${
                  item.danger ? "text-[var(--color-error)]" : "text-[var(--color-text-secondary)]"
                }`}
              >
                {item.icon}
                {item.label}
              </button>
            ))}
          </div>
        </>
      )}
    </div>
  );
}

/** 渠道行内操作组：不折叠，图标按钮直接平铺（快捷连接弹窗用，title 提供文案）。 */
export function ChannelInlineActions({ items }: { items: ChannelMenuItem[] }) {
  return (
    <div className="flex items-center gap-0.5">
      {items.map((item) => (
        <Tooltip key={item.label} content={item.label} side="top">
          <button
            onClick={item.onSelect}
            disabled={item.disabled}
            aria-label={item.label}
            className={`flex h-7 w-7 items-center justify-center rounded-md transition-colors hover:bg-[var(--color-bg-settings)] disabled:cursor-not-allowed disabled:opacity-40 ${
              item.danger
                ? "text-[var(--color-error)]"
                : "text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            {item.icon}
          </button>
        </Tooltip>
      ))}
    </div>
  );
}
