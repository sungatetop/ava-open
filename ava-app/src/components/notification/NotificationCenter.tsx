// 消息通知中心：铃铛入口（未读徽标）+ 下拉面板。
// 面板列表：未读加粗 + 红点、级别色点、相对时间；点击条目标记已读并按 §7.3 的
// ava:// 协议跳转内部视图（无法解析则忽略，绝不打开浏览器）。
import { useEffect, useRef, useState } from "react";
import { Bell } from "lucide-react";
import { useNotificationStore } from "../../store/notificationStore";
import { useAppViewStore } from "../../store/appViewStore";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";
import type { NotificationItem, NotificationLevel, SettingsTab } from "../../types";

/** 面板宽度（px）。 */
const PANEL_WIDTH = 340;

/** 级别 → 色点颜色（消费 design token）。 */
const LEVEL_COLOR: Record<NotificationLevel, string> = {
  info: "var(--color-info)",
  success: "var(--color-success)",
  warning: "var(--color-warning)",
  critical: "var(--color-error)",
};

/** ava://settings/<tab> 解析白名单（与 types/ui.ts 的 SettingsTab 联合保持一致）。 */
const SETTINGS_TABS = new Set<string>([
  "user",
  "model",
  "memory",
  "creative",
  "browser",
  "comfy",
  "search",
  "computer",
  "voice",
  "tts",
  "permission",
  "sandbox",
  "devenv",
  "channel",
  "square",
  "skill_learning",
  "telemetry",
  "about",
]);

/** published_at（Unix 秒）→ 相对时间。 */
function formatRelativeTime(seconds: number): string {
  const time = seconds * 1000;
  if (!Number.isFinite(time) || time <= 0) return "";
  const diff = Date.now() - time;
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (diff < minute) return "刚刚";
  if (diff < hour) return `${Math.floor(diff / minute)} 分钟前`;
  if (diff < day) return `${Math.floor(diff / hour)} 小时前`;
  if (diff < 7 * day) return `${Math.floor(diff / day)} 天前`;
  return new Date(time).toLocaleDateString();
}

/** ava:// link → 内部 View 切换（§7.3 协议）；无法解析则忽略，绝不打开浏览器。 */
function openNotificationLink(link: string): void {
  // 仅接受 ava:// 协议，http(s) 等外链一律忽略。
  if (!link.startsWith("ava://")) return;
  const target = link.slice("ava://".length).replace(/^\/+/, "");
  const view = useAppViewStore.getState();
  if (target === "chat") {
    view.setCurrentView("chat");
    return;
  }
  if (target === "settings") {
    view.setCurrentView("settings");
    return;
  }
  if (target.startsWith("settings/")) {
    const tab = target.slice("settings/".length);
    if (SETTINGS_TABS.has(tab)) {
      view.openSettingsTab(tab as SettingsTab);
    } else {
      view.setCurrentView("settings");
    }
    return;
  }
  // 其余未支持目标（如 ava://notification）忽略。
}

/** 通知条目：未读加粗 + 红点，级别色点，相对时间；点击标记已读并跳 link。 */
function NotificationRow({ item, onClose }: { item: NotificationItem; onClose: () => void }) {
  const markRead = useNotificationStore((s) => s.markRead);
  const unread = item.read_at === null;
  return (
    <Tooltip content={item.title} variant="multiline" side="top" wrapperClassName="block w-full">
      <button
        type="button"
        onClick={() => {
          void markRead(item.id);
          if (item.link) openNotificationLink(item.link);
          onClose();
        }}
        className="flex w-full items-start gap-2 px-3 py-2 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <span
          className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full"
          style={{ backgroundColor: LEVEL_COLOR[item.level] }}
          aria-hidden="true"
        />
        <span className="min-w-0 flex-1">
          <span className="flex items-center gap-1.5">
            <span
              className={`min-w-0 flex-1 truncate text-13 ${
                unread
                  ? "font-semibold text-[var(--color-text-primary)]"
                  : "font-normal text-[var(--color-text-secondary)]"
              }`}
            >
              {item.title}
            </span>
            {unread && <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-error)]" />}
          </span>
          {item.body ? (
            <span className="mt-0.5 line-clamp-2 block text-11 text-[var(--color-text-tertiary)]">
              {item.body}
            </span>
          ) : null}
          <span className="mt-0.5 block text-11 text-[var(--color-text-tertiary)]">
            {formatRelativeTime(item.published_at)}
          </span>
        </span>
      </button>
    </Tooltip>
  );
}

/** 通知中心：铃铛按钮（未读徽标）+ 下拉面板（列表 / 全部已读）。 */
export function NotificationCenter() {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const unread = useNotificationStore((s) => s.unread);
  const items = useNotificationStore((s) => s.items);
  const disabled = useNotificationStore((s) => s.disabled);
  const markAllRead = useNotificationStore((s) => s.markAllRead);

  // 点击面板外关闭（面板与铃铛命中则豁免）。
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (rootRef.current?.contains(e.target as Node)) return;
      setOpen(false);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);

  return (
    <div ref={rootRef} className="relative flex items-center">
      <Tooltip content="通知中心" side="bottom">
        <button
          type="button"
          aria-label="通知中心"
          onClick={() => setOpen((v) => !v)}
          className="relative flex h-7 items-center rounded-sm px-2 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
        >
          <Bell size={16} />
          {unread > 0 && (
            <span className="absolute -right-0.5 -top-0 min-w-[14px] rounded-full bg-[var(--color-error)] px-1 text-center text-10 leading-[14px] font-medium text-[var(--color-text-on-accent)]">
              {unread > 99 ? "99+" : unread}
            </span>
          )}
        </button>
      </Tooltip>
      <PopoverPanel
        open={open}
        dir="down"
        className="absolute left-0 top-full z-[var(--z-dropdown)] mt-2 flex max-h-[420px] flex-col overflow-hidden rounded-lg bg-[var(--color-bg-panel)] shadow-[var(--shadow-xl)] theme-transition"
      >
        <div style={{ width: PANEL_WIDTH }} className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="flex shrink-0 items-center justify-between border-b border-[var(--color-border-default)] px-3 py-2">
            <span className="text-13 font-semibold text-[var(--color-text-primary)]">
              通知中心{unread > 0 ? `（${unread} 条未读）` : ""}
            </span>
            <button
              type="button"
              disabled={unread === 0}
              onClick={() => void markAllRead()}
              className="rounded-sm px-1.5 py-0.5 text-12 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:cursor-default disabled:text-[var(--color-text-tertiary)] disabled:hover:bg-transparent"
            >
              全部已读
            </button>
          </div>
          <div className="custom-scrollbar min-h-0 flex-1 overflow-y-auto py-1">
            {items.length === 0 ? (
              <div className="px-3 py-10 text-center text-12 text-[var(--color-text-tertiary)]">
                {disabled ? "团队通知仅企业账号可用" : "暂无通知"}
              </div>
            ) : (
              items.map((item) => (
                <NotificationRow key={item.id} item={item} onClose={() => setOpen(false)} />
              ))
            )}
          </div>
        </div>
      </PopoverPanel>
    </div>
  );
}
