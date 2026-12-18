// 插件中心共享卡片语言：常量类名、tone 配色助手、状态行与 Tab 定义。
// 从 PluginCenterView 抽出（P1-2 文件规模治理），供主页卡片、已安装页、详情页共用。
import { Package, Server, Zap } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { PluginInfo } from "../../types/plugin";
import type { PluginCenterTab } from "./pluginCenterData";

export const TABS: Array<{ id: PluginCenterTab; label: string; icon: React.ReactNode }> = [
  { id: "plugins", label: "插件", icon: <Package size={15} /> },
  { id: "skills", label: "技能", icon: <Zap size={15} /> },
  { id: "mcps", label: "MCP", icon: <Server size={15} /> },
];

/* ══════════ 统一卡片语言助手（对齐自动化/编排/团队页） ══════════ */

/** 卡片基座：radius-lg + hover 背景反馈 + 键盘可达 ring。 */
export const CARD_BASE =
  "group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40";

/** hover 淡入操作组：display:none→flex 完全不占位（避免挤压文字竖排）。 */
export const HOVER_ACTIONS = "hidden shrink-0 items-center gap-1 group-hover:flex group-focus-within:flex";

/** 管理页行内操作组：常驻显示（删除/卸载入口不藏在 hover 里），避免 hover 时 ToggleSwitch 水平跳动。 */
export const ROW_ACTIONS = "flex shrink-0 items-center gap-1";

export const ICON_BTN =
  "flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-50";
export const ICON_BTN_DANGER =
  "flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)] disabled:opacity-50";
export const INSTALL_BTN =
  "inline-flex h-[26px] items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]";

/** 卡片标题：默认截断 + title 提示全文（hover 变行数会引起卡片内容竖向回流）。 */
export const CARD_NAME =
  "min-w-0 truncate text-13 font-semibold leading-snug text-[var(--color-text-primary)]";

/** 版本徽标（accent 胶囊）。 */
export const VER_BADGE =
  "shrink-0 rounded-full bg-[var(--color-accent-subtle)] px-1.5 py-px font-mono text-10 font-semibold tabular-nums text-[var(--color-accent)]";

/** 分组标题计数胶囊（对齐自动化页）。 */
export const GROUP_CNT =
  "inline-flex h-[17px] items-center rounded-full bg-[var(--color-bg-active)] px-2 text-11 font-semibold tabular-nums text-[var(--color-text-tertiary)]";

/** 图标 tile 配色：tone 色；muted 表示灰（inline 注入规避 Tailwind 扫描器无法提取插值类名）。 */
export function tileStyle(tone: string): React.CSSProperties {
  if (tone === "muted") return { background: "var(--color-bg-active)", color: "var(--color-text-quaternary)" };
  return { background: `var(--tone-${tone}-subtle)`, color: `var(--tone-${tone})` };
}

/** 插件作用域 → tile tone：内置蓝 / 工作区紫 / 全局青。 */
export function scopeTone(p: PluginInfo): string {
  if (p.scope === "builtin") return "blue";
  if (p.scope === "workspace") return "violet";
  return "cyan";
}

/** MCP 状态 → tile tone：运行绿 / 失败红 / 其余灰。 */
export function mcpTileTone(cls: "run" | "stop" | "err"): string {
  if (cls === "run") return "green";
  if (cls === "err") return "rose";
  return "muted";
}

/** MCP 状态点着色口径（对齐 mcpStatus 的 cls）。 */
export const MCP_STATUS_COLOR: Record<"run" | "stop" | "err", string> = {
  run: "var(--tone-green)",
  stop: "var(--color-text-quaternary)",
  err: "var(--color-error)",
};

/** 双态状态文案：启用绿 / 停用·未安装灰。 */
export function onOffStatus(on: boolean, onLabel: string, offLabel: string): { label: string; color: string } {
  return on
    ? { label: onLabel, color: "var(--tone-green)" }
    : { label: offLabel, color: "var(--color-text-quaternary)" };
}

/** SkillHub 计数展示（1.2k / 3.4w 简写，对齐上游广场习惯）。 */
export function formatHubCount(n: number): string {
  if (n >= 10000) return `${(n / 10000).toFixed(1)}w`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

/** 状态行：彩点 + 着色文本 · 点分隔 sub（口径对齐团队页/自动化页 STATUS_META）。 */
export function StatusLine({
  color,
  ping,
  title,
  label,
  sub,
}: {
  color: string;
  ping?: boolean;
  title?: string;
  label: string;
  sub?: string;
}) {
  return (
    <div className="mt-1 flex min-w-0 items-center gap-1.5">
      <span className="relative flex h-1.5 w-1.5 shrink-0">
        {ping && (
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-75" style={{ background: color }} />
        )}
        <span className="relative inline-flex h-1.5 w-1.5 rounded-full" style={{ background: color }} />
      </span>
      <Tooltip content={title} variant="multiline" side="top" disabled={!title}>
        <span className="shrink-0 whitespace-nowrap text-11 font-semibold" style={{ color }}>
          {label}
        </span>
      </Tooltip>
      {sub && (
        <>
          <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
          <span className="min-w-0 truncate whitespace-nowrap text-11 font-medium text-[var(--color-text-quaternary)]">{sub}</span>
        </>
      )}
    </div>
  );
}
