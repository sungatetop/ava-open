// 插件中心卡片集合：插件卡 / 技能卡 / 广场技能卡 / SkillHub 卡 / 全局 MCP 卡 / 插件 MCP 卡。
// 从 PluginCenterView 抽出（P1-2 文件规模治理）：原先是闭包内组件，依赖外层 30+ 个 state；
// 现改为显式 props，卡片只关心「展示 + 回调」，不再直接读写页面状态。
import { Fragment } from "react";
import { Download, Package, Pause, Pencil, Play, Plus, Server, ShieldCheck, Star, Trash2, Zap } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillSquareItem } from "../../types/skill";
import { PluginMcpEntry, mcpServerDesc, mcpStatus, pluginScopeLabel, skillScopeLabel } from "./pluginCenterData";
import {
  CARD_BASE,
  CARD_NAME,
  HOVER_ACTIONS,
  ICON_BTN,
  ICON_BTN_DANGER,
  INSTALL_BTN,
  MCP_STATUS_COLOR,
  ROW_ACTIONS,
  StatusLine,
  VER_BADGE,
  formatHubCount,
  mcpTileTone,
  onOffStatus,
  scopeTone,
  tileStyle,
} from "./pluginCenterUi";

/** 插件卡：已安装显示启停/卸载（hover 淡入），市场可装显示安装（常驻主 CTA）。 */
export function PluginCard({
  plugin: p,
  installed,
  busy,
  onOpen,
  onToggle,
  onUninstall,
  onInstall,
}: {
  plugin: PluginInfo;
  installed: boolean;
  busy: string | null;
  onOpen: () => void;
  onToggle: () => void;
  onUninstall: () => void;
  onInstall: () => void;
}) {
  const st = installed ? onOffStatus(p.enabled, "使用中", "已停用") : { label: "未安装", color: "var(--color-text-quaternary)" };
  const caps = [
    p.components.skills.length ? `${p.components.skills.length} 技能` : "",
    p.components.mcpServers.length ? `${p.components.mcpServers.length} MCP` : "",
    p.components.agents.length ? `${p.components.agents.length} Agent` : "",
  ].filter(Boolean);
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`${p.displayName || p.name}，查看详情`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm text-18 leading-none transition-transform group-hover:scale-105"
          style={tileStyle(installed ? scopeTone(p) : "muted")}
        >
          {p.icon ? p.icon : <Package size={18} />}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={p.displayName || p.name} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block`}>{p.displayName || p.name}</span>
            </Tooltip>
            {installed && <span className={VER_BADGE}>v{p.version}</span>}
          </div>
          <StatusLine color={st.color} label={st.label} sub={pluginScopeLabel(p)} />
        </div>
        {/* 未安装（市场可装）卡：安装是主 CTA，常驻显示不藏 hover（UX 报告 V3）；
            已安装卡的启停/卸载是次要操作，保持 hover 淡入避免挤压标题列。 */}
        <div className={installed ? HOVER_ACTIONS : ROW_ACTIONS}>
          {installed ? (
            <>
              <Tooltip content={p.enabled ? "停用" : "启用"} side="top">
                <button
                  className={ICON_BTN}
                  aria-label={p.enabled ? "停用" : "启用"}
                  disabled={busy === `plugin:${p.id}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onToggle();
                  }}
                >
                  {p.enabled ? <Pause size={14} /> : <Play size={14} />}
                </button>
              </Tooltip>
              <Tooltip content="卸载" side="top">
                <button
                  className={ICON_BTN_DANGER}
                  aria-label="卸载"
                  onClick={(e) => {
                    e.stopPropagation();
                    onUninstall();
                  }}
                >
                  <Trash2 size={14} />
                </button>
              </Tooltip>
            </>
          ) : (
            <button
              className={INSTALL_BTN}
              disabled={busy === `install:${p.id}`}
              onClick={(e) => {
                e.stopPropagation();
                onInstall();
              }}
            >
              <Plus size={12} /> {busy === `install:${p.id}` ? "安装中…" : "安装"}
            </button>
          )}
        </div>
      </div>
      <p className="line-clamp-2 min-h-[2.5rem] text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {p.description || "暂无描述"}
      </p>
      {caps.length > 0 && (
        <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-subtle)] pt-2.5 text-11 font-medium tabular-nums text-[var(--color-text-quaternary)]">
          {caps.map((cap, i) => (
            <Fragment key={cap}>
              {i > 0 && <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />}
              <span className="whitespace-nowrap">{cap}</span>
            </Fragment>
          ))}
        </div>
      )}
    </div>
  );
}

/** 本地技能卡：插件提供的技能不提供编辑/删除（随插件管理）。 */
export function SkillCard({
  skill: s,
  owner,
  busy,
  onOpen,
  onToggle,
  onEdit,
  onDelete,
}: {
  skill: Skill;
  owner?: PluginInfo;
  busy: string | null;
  onOpen: () => void;
  onToggle: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const st = onOffStatus(s.enabled, "已启用", "已停用");
  const source = owner ? `插件 · ${owner.displayName || owner.name}` : skillScopeLabel(s.scope);
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`技能 ${s.name}，查看详情`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={tileStyle(s.enabled ? "amber" : "muted")}
        >
          <Zap size={18} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={s.name} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block font-mono text-12`}>{s.name}</span>
            </Tooltip>
          </div>
          <StatusLine color={st.color} label={st.label} sub={source} />
        </div>
        <div className={HOVER_ACTIONS}>
          <Tooltip content={s.enabled ? "停用" : "启用"} side="top">
            <button
              className={ICON_BTN}
              aria-label={s.enabled ? "停用" : "启用"}
              disabled={busy === `skill:${s.name}`}
              onClick={(e) => {
                e.stopPropagation();
                onToggle();
              }}
            >
              {s.enabled ? <Pause size={14} /> : <Play size={14} />}
            </button>
          </Tooltip>
          {!owner && (
            <>
              <Tooltip content="编辑" side="top">
                <button
                  className={ICON_BTN}
                  aria-label="编辑"
                  onClick={(e) => {
                    e.stopPropagation();
                    onEdit();
                  }}
                >
                  <Pencil size={14} />
                </button>
              </Tooltip>
              <Tooltip content="删除" side="top">
                <button
                  className={ICON_BTN_DANGER}
                  aria-label="删除"
                  onClick={(e) => {
                    e.stopPropagation();
                    onDelete();
                  }}
                >
                  <Trash2 size={14} />
                </button>
              </Tooltip>
            </>
          )}
        </div>
      </div>
      <p className="line-clamp-2 min-h-[2.5rem] text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {s.description || "（无描述）"}
      </p>
      {s.origin === "skill-learning" && (
        <div className="mt-auto flex items-center border-t border-[var(--color-border-subtle)] pt-2.5">
          <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("violet")}>
            自动学习
          </span>
        </div>
      )}
    </div>
  );
}

/** 本地广场技能卡：整卡点击即安装（安装是唯一动作）。 */
export function SquareSkillCard({
  item: s,
  busy,
  onInstall,
}: {
  item: SkillSquareItem;
  busy: string | null;
  onInstall: () => void;
}) {
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`安装技能 ${s.displayName || s.name}`}
      onClick={onInstall}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onInstall();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={tileStyle("muted")}
        >
          <Package size={18} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={s.displayName || s.name} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block text-12`}>{s.displayName || s.name}</span>
            </Tooltip>
            {s.version && <span className={VER_BADGE}>v{s.version}</span>}
          </div>
          {s.displayName && s.displayName !== s.name && (
            <span className="block truncate font-mono text-10 text-[var(--color-text-quaternary)]">{s.name}</span>
          )}
          <StatusLine color="var(--color-text-quaternary)" label="未安装" sub="广场" />
        </div>
        {/* 广场技能卡：安装是主 CTA，常驻显示不藏 hover（UX 报告 V3）。 */}
        <div className={ROW_ACTIONS}>
          <button
            className={INSTALL_BTN}
            disabled={busy === `skill-install:${s.slug}`}
            onClick={(e) => {
              e.stopPropagation();
              onInstall();
            }}
          >
            <Plus size={12} /> {busy === `skill-install:${s.slug}` ? "安装中…" : "安装"}
          </button>
        </div>
      </div>
      <p className="line-clamp-2 min-h-[2.5rem] text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {s.summary || s.description || "（无描述）"}
      </p>
      <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-subtle)] pt-2.5 text-11 text-[var(--color-text-quaternary)]">
        {s.category && (
          <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("cyan")}>
            {s.category}
          </span>
        )}
        {s.author && (
          <span className="truncate">
            by <strong className="font-semibold text-[var(--color-text-tertiary)]">{s.author}</strong>
          </span>
        )}
      </div>
    </div>
  );
}

/** SkillHub 市场卡片：下载量 / 星标 / 认证与来源徽章，点击进入远端详情。 */
export function HubSkillCard({
  item: s,
  installed,
  installing,
  onOpen,
  onInstall,
}: {
  item: SkillSquareItem;
  installed: boolean;
  installing: boolean;
  onOpen: () => void;
  onInstall: () => void;
}) {
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`SkillHub 技能 ${s.displayName || s.slug}，查看详情`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={tileStyle(installed ? "amber" : "cyan")}
        >
          {s.iconUrl ? (
            <img src={s.iconUrl} alt="" className="h-6 w-6 rounded-sm object-contain" />
          ) : (
            <Download size={18} />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={s.displayName || s.slug} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block`}>{s.displayName || s.slug}</span>
            </Tooltip>
            {s.version && <span className={VER_BADGE}>v{s.version}</span>}
          </div>
          {s.displayName !== s.slug && (
            <span className="block truncate font-mono text-10 text-[var(--color-text-quaternary)]">{s.slug}</span>
          )}
          <StatusLine
            color={installed ? "var(--tone-green)" : "var(--color-text-quaternary)"}
            label={installed ? "已安装" : "SkillHub"}
            sub={s.author || undefined}
          />
        </div>
        {/* 市场未装卡：安装为主 CTA 常驻（V3）；已装卡徽章保持 hover 淡入。 */}
        <div className={installed ? HOVER_ACTIONS : ROW_ACTIONS}>
          {installed ? (
            <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("green")}>
              已安装
            </span>
          ) : (
            <button
              className={INSTALL_BTN}
              disabled={installing}
              onClick={(e) => {
                e.stopPropagation();
                onInstall();
              }}
            >
              <Plus size={12} /> {installing ? "安装中…" : "安装"}
            </button>
          )}
        </div>
      </div>
      <p className="line-clamp-2 min-h-[2.5rem] text-12 leading-relaxed text-[var(--color-text-tertiary)]">
        {s.summary || s.description || "（无描述）"}
      </p>
      <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-subtle)] pt-2.5 text-11 font-medium tabular-nums text-[var(--color-text-quaternary)]">
        {s.verified && (
          <span className="flex items-center gap-0.5 text-[var(--tone-green)]">
            <ShieldCheck size={12} /> 已认证
          </span>
        )}
        {s.category && (
          <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("cyan")}>
            {s.category}
          </span>
        )}
        <span className="ml-auto flex items-center gap-1 whitespace-nowrap">
          <Download size={12} /> {formatHubCount(s.stats?.downloads ?? 0)}
        </span>
        <span className="flex items-center gap-1 whitespace-nowrap">
          <Star size={12} /> {formatHubCount(s.stats?.stars ?? 0)}
        </span>
      </div>
    </div>
  );
}

/** 全局 MCP 卡：启停 / 编辑 / 删除。 */
export function GlobalMcpCard({
  server: m,
  busy,
  onOpen,
  onToggle,
  onEdit,
  onDelete,
}: {
  server: McpServer;
  busy: string | null;
  onOpen: () => void;
  onToggle: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const enabled = m.enabled !== false;
  const st = mcpStatus(enabled, enabled);
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`MCP ${m.name}，查看详情`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={tileStyle(mcpTileTone(st.cls))}
        >
          <Server size={18} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={m.name} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block`}>{m.name}</span>
            </Tooltip>
          </div>
          <StatusLine color={MCP_STATUS_COLOR[st.cls]} ping={st.cls === "run"} label={st.txt} sub="全局配置" />
        </div>
        <div className={HOVER_ACTIONS}>
          <Tooltip content={enabled ? "停止" : "启用"} side="top">
            <button
              className={ICON_BTN}
              aria-label={enabled ? "停止" : "启用"}
              disabled={busy === `mcp:${m.name}`}
              onClick={(e) => {
                e.stopPropagation();
                onToggle();
              }}
            >
              {enabled ? <Pause size={14} /> : <Play size={14} />}
            </button>
          </Tooltip>
          <Tooltip content="编辑" side="top">
            <button
              className={ICON_BTN}
              aria-label="编辑"
              onClick={(e) => {
                e.stopPropagation();
                onEdit();
              }}
            >
              <Pencil size={14} />
            </button>
          </Tooltip>
          <Tooltip content="删除" side="top">
            <button
              className={ICON_BTN_DANGER}
              aria-label="删除"
              onClick={(e) => {
                e.stopPropagation();
                onDelete();
              }}
            >
              <Trash2 size={14} />
            </button>
          </Tooltip>
        </div>
      </div>
      <p className="truncate font-mono text-11 leading-relaxed text-[var(--color-text-tertiary)]">{mcpServerDesc(m)}</p>
      <div className="mt-auto flex items-center border-t border-[var(--color-border-subtle)] pt-2.5">
        <span className="whitespace-nowrap font-mono text-11 text-[var(--color-text-quaternary)]">{m.transport || "?"}</span>
      </div>
    </div>
  );
}

/** 插件自带 MCP 卡：启停随所属插件联动。 */
export function PluginMcpCard({
  entry: m,
  busy,
  onOpen,
  onToggle,
}: {
  entry: PluginMcpEntry;
  busy: string | null;
  onOpen: () => void;
  onToggle: () => void;
}) {
  const st = mcpStatus(m.plugin.enabled, m.running, m.error);
  return (
    <div
      className={CARD_BASE}
      role="button"
      tabIndex={0}
      aria-label={`MCP ${m.name}，查看详情`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
          style={tileStyle(mcpTileTone(st.cls))}
        >
          <Package size={18} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <Tooltip content={m.name} side="top" wrapperClassName="block min-w-0">
              <span className={`${CARD_NAME} block font-mono text-12`}>{m.name}</span>
            </Tooltip>
          </div>
          <StatusLine
            color={MCP_STATUS_COLOR[st.cls]}
            ping={st.cls === "run"}
            title={m.error}
            label={st.txt}
            sub={`插件 · ${m.plugin.displayName || m.plugin.name}`}
          />
        </div>
        <div className={HOVER_ACTIONS}>
          <Tooltip content="随插件启停" side="top">
            <button
              className={ICON_BTN}
              aria-label="随插件启停"
              disabled={busy === `plugin:${m.plugin.id}`}
              onClick={(e) => {
                e.stopPropagation();
                onToggle();
              }}
            >
              {m.plugin.enabled ? <Pause size={14} /> : <Play size={14} />}
            </button>
          </Tooltip>
        </div>
      </div>
      <p className="truncate font-mono text-11 leading-relaxed text-[var(--color-text-tertiary)]">
        {mcpServerDesc({ transport: m.transport, command: m.command, args: m.args } as McpServer)}
      </p>
      <div className="mt-auto flex items-center border-t border-[var(--color-border-subtle)] pt-2.5">
        <span className="whitespace-nowrap font-mono text-11 text-[var(--color-text-quaternary)]">{m.transport}</span>
        {m.toolsCount > 0 && (
          <span className="ml-auto whitespace-nowrap text-11 font-medium tabular-nums text-[var(--color-text-quaternary)]">
            {m.toolsCount} 工具
          </span>
        )}
      </div>
    </div>
  );
}
