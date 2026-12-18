// 插件中心「已安装管理」页：插件 / 技能 / MCP 三分区的启停与卸载入口。
// 从 PluginCenterView 抽出（P1-2 文件规模治理），纯展示 + 回调，无内部状态。
import { Info, Package, Pencil, Server, Trash2, Zap } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill } from "../../types/skill";
import { ToggleSwitch } from "./PluginCenterDetail";
import {
  GROUP_CNT,
  ICON_BTN,
  ICON_BTN_DANGER,
  MCP_STATUS_COLOR,
  ROW_ACTIONS,
  StatusLine,
  VER_BADGE,
  mcpTileTone,
  onOffStatus,
  scopeTone,
  tileStyle,
} from "./pluginCenterUi";
import {
  PluginCenterDetailTarget,
  PluginMcpEntry,
  mcpStatus,
  pluginScopeLabel,
  skillScopeLabel,
} from "./pluginCenterData";

export function InstalledPage({
  plugins,
  skills,
  skillOwner,
  mcps,
  pluginMcps,
  busy,
  onBack,
  onOpenDetail,
  onTogglePlugin,
  onUninstallPlugin,
  onToggleSkill,
  onEditSkill,
  onDeleteSkill,
  onToggleGlobalMcp,
  onTogglePluginMcp,
  onEditGlobalMcp,
  onRemoveGlobalMcp,
}: {
  plugins: PluginInfo[];
  skills: Skill[];
  skillOwner: Map<string, PluginInfo>;
  mcps: McpServer[];
  pluginMcps: PluginMcpEntry[];
  busy: string | null;
  onBack: () => void;
  onOpenDetail: (target: PluginCenterDetailTarget) => void;
  onTogglePlugin: (p: PluginInfo) => void;
  onUninstallPlugin: (p: PluginInfo) => void;
  onToggleSkill: (s: Skill) => void;
  onEditSkill: (s: Skill) => void;
  onDeleteSkill: (s: Skill) => void;
  onToggleGlobalMcp: (s: McpServer) => void;
  onTogglePluginMcp: (entry: PluginMcpEntry) => void;
  onEditGlobalMcp: (s: McpServer) => void;
  onRemoveGlobalMcp: (s: McpServer) => void;
}) {
  const emptyRow = (text: string) => (
    <div className="cap-list">
      <div className="cap-item">
        <div className="cap-info">
          <div className="cap-desc">{text}</div>
        </div>
      </div>
    </div>
  );

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className="back-bar">
        <button className="back-btn" onClick={onBack}>
          返回插件中心
        </button>
        <span className="breadcrumb">已安装管理</span>
      </div>
      <div className="flex-1 overflow-y-auto custom-scrollbar">
        <div className="px-8 pt-7">
          <h2 className="text-20 font-semibold tracking-tight text-[var(--color-text-primary)]">管理已安装</h2>
          <p className="mt-1.5 text-13 text-[var(--color-text-secondary)]">
            启用或卸载你个人的插件、技能与 MCP server。停用即时生效：其能力将从会话工具面移除。
          </p>
        </div>

        <div className="flex flex-col gap-6 px-8 pb-10 pt-5">
          {/* 插件分区 */}
          <div>
            <div className="group-title">
              插件 <span className={GROUP_CNT}>{plugins.length}</span>
            </div>
            {plugins.length === 0 ? (
              emptyRow("暂无已安装插件，可在插件 Tab 安装")
            ) : (
              <div className="cap-list">
                {plugins.map((p) => {
                  const st = onOffStatus(p.enabled, "使用中", "已停用");
                  const caps = [
                    p.components.skills.length ? `${p.components.skills.length} 技能` : "",
                    p.components.mcpServers.length ? `${p.components.mcpServers.length} MCP` : "",
                    p.components.agents.length ? `${p.components.agents.length} Agent` : "",
                  ].filter(Boolean);
                  return (
                    <div key={p.id} className="cap-item group">
                      <div
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-sm text-14 leading-none"
                        style={tileStyle(p.enabled ? scopeTone(p) : "muted")}
                      >
                        {p.icon ? p.icon : <Package size={14} />}
                      </div>
                      <div className="cap-info">
                        <div className="cap-name">
                          {p.displayName || p.name}
                          <span className={VER_BADGE}>v{p.version}</span>
                        </div>
                        <StatusLine
                          color={st.color}
                          label={st.label}
                          sub={`${pluginScopeLabel(p)} · ${caps.join(" · ") || "无组件"}`}
                        />
                      </div>
                      <div className={`${ROW_ACTIONS} mr-1`}>
                        <Tooltip content="详情" side="top">
                          <button className={ICON_BTN} aria-label="详情" onClick={() => onOpenDetail({ kind: "plugin", id: p.id })}>
                            <Info size={14} />
                          </button>
                        </Tooltip>
                        <Tooltip content="卸载" side="top">
                          <button className={ICON_BTN_DANGER} aria-label="卸载" onClick={() => onUninstallPlugin(p)}>
                            <Trash2 size={14} />
                          </button>
                        </Tooltip>
                      </div>
                      <ToggleSwitch
                        on={p.enabled}
                        disabled={busy === `plugin:${p.id}`}
                        label={`插件 ${p.displayName || p.name} ${p.enabled ? "停用" : "启用"}`}
                        onClick={() => onTogglePlugin(p)}
                      />
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* 技能分区 */}
          <div>
            <div className="group-title">
              技能 <span className={GROUP_CNT}>{skills.length}</span>
            </div>
            {skills.length === 0 ? (
              emptyRow("暂无技能")
            ) : (
              <div className="cap-list">
                {skills.map((s) => {
                  const owner = skillOwner.get(s.name);
                  const st = onOffStatus(s.enabled, "已启用", "已停用");
                  return (
                    <div key={s.name} className="cap-item group">
                      <div
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-sm"
                        style={tileStyle(s.enabled ? "amber" : "muted")}
                      >
                        <Zap size={14} />
                      </div>
                      <div className="cap-info">
                        <div className="cap-name font-mono">{s.name}</div>
                        <StatusLine
                          color={st.color}
                          label={st.label}
                          sub={owner ? `插件 · ${owner.displayName || owner.name}` : skillScopeLabel(s.scope)}
                        />
                      </div>
                      {!owner ? (
                        <div className={`${ROW_ACTIONS} mr-1`}>
                          <Tooltip content="编辑" side="top">
                            <button className={ICON_BTN} aria-label="编辑" onClick={() => onEditSkill(s)}>
                              <Pencil size={14} />
                            </button>
                          </Tooltip>
                          <Tooltip content="删除" side="top">
                            <button className={ICON_BTN_DANGER} aria-label="删除" onClick={() => onDeleteSkill(s)}>
                              <Trash2 size={14} />
                            </button>
                          </Tooltip>
                        </div>
                      ) : (
                        <div className={`${ROW_ACTIONS} mr-1`}>
                          <Tooltip content="随插件管理 · 查看插件详情" side="top">
                            <button
                              className={ICON_BTN}
                              aria-label="随插件管理 · 查看插件详情"
                              onClick={() => onOpenDetail({ kind: "plugin", id: owner.id })}
                            >
                              <Info size={14} />
                            </button>
                          </Tooltip>
                        </div>
                      )}
                      <ToggleSwitch
                        on={s.enabled}
                        disabled={busy === `skill:${s.name}`}
                        label={`技能 ${s.name} ${s.enabled ? "停用" : "启用"}`}
                        onClick={() => onToggleSkill(s)}
                      />
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* MCP 分区 */}
          <div>
            <div className="group-title">
              MCP Servers <span className={GROUP_CNT}>{mcps.length + pluginMcps.length}</span>
            </div>
            {mcps.length + pluginMcps.length === 0 ? (
              emptyRow("暂无 MCP server")
            ) : (
              <div className="cap-list">
                {mcps.map((m) => {
                  const enabled = m.enabled !== false;
                  const st = mcpStatus(enabled, enabled);
                  return (
                    <div key={m.name} className="cap-item group">
                      <div
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-sm"
                        style={tileStyle(mcpTileTone(st.cls))}
                      >
                        <Server size={14} />
                      </div>
                      <div className="cap-info">
                        <div className="cap-name">{m.name}</div>
                        <StatusLine color={MCP_STATUS_COLOR[st.cls]} ping={st.cls === "run"} label={st.txt} sub={`${m.transport || "?"} · 全局配置`} />
                      </div>
                      <div className={`${ROW_ACTIONS} mr-1`}>
                        <Tooltip content="编辑" side="top">
                          <button className={ICON_BTN} aria-label="编辑" onClick={() => onEditGlobalMcp(m)}>
                            <Pencil size={14} />
                          </button>
                        </Tooltip>
                        <Tooltip content="删除" side="top">
                          <button className={ICON_BTN_DANGER} aria-label="删除" onClick={() => onRemoveGlobalMcp(m)}>
                            <Trash2 size={14} />
                          </button>
                        </Tooltip>
                      </div>
                      <ToggleSwitch
                        on={enabled}
                        disabled={busy === `mcp:${m.name}`}
                        label={`MCP ${m.name} ${enabled ? "停用" : "启用"}`}
                        onClick={() => onToggleGlobalMcp(m)}
                      />
                    </div>
                  );
                })}
                {pluginMcps.map((m) => {
                  const st = mcpStatus(m.plugin.enabled, m.running, m.error);
                  return (
                    <div key={m.runtimeName} className="cap-item group">
                      <div
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-sm"
                        style={tileStyle(mcpTileTone(st.cls))}
                      >
                        <Package size={14} />
                      </div>
                      <div className="cap-info">
                        <div className="cap-name">{m.name}</div>
                        <StatusLine
                          color={MCP_STATUS_COLOR[st.cls]}
                          ping={st.cls === "run"}
                          title={m.error}
                          label={st.txt}
                          sub={`${m.transport} · 插件 · ${m.plugin.displayName || m.plugin.name}${m.toolsCount > 0 ? ` · ${m.toolsCount} 工具` : ""}`}
                        />
                      </div>
                      <div className={`${ROW_ACTIONS} mr-1`}>
                        <Tooltip content="随插件管理 · 查看插件详情" side="top">
                          <button
                            className={ICON_BTN}
                            aria-label="随插件管理 · 查看插件详情"
                            onClick={() => onOpenDetail({ kind: "plugin", id: m.plugin.id })}
                          >
                            <Info size={14} />
                          </button>
                        </Tooltip>
                      </div>
                      <ToggleSwitch
                        on={m.plugin.enabled}
                        disabled={busy === `plugin:${m.plugin.id}`}
                        label={`MCP ${m.name}（随插件启停）`}
                        onClick={() => onTogglePluginMcp(m)}
                      />
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
