// 插件中心统一视图的共享类型与数据派生助手（对齐 plugin-center-unified-mockup 原型）。
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillEntryScope } from "../../types/skill";

/** 插件中心页内 Tab。 */
export type PluginCenterTab = "plugins" | "skills" | "mcps";

/** 页内视图：主页 / 已安装管理页 / 详情页。 */
export type PluginCenterMode = "home" | "installed" | "detail";

/** 详情页目标（kind + id）。 */
export interface PluginCenterDetailTarget {
  kind: "plugin" | "skill" | "mcp";
  id: string;
}

/** 由已安装插件派生的 MCP server 条目（运行时命名空间 `plugin_*`）。 */
export interface PluginMcpEntry {
  /** 运行时 server 名（全局 MCP 注册表中的名字）。 */
  runtimeName: string;
  /** 组件名（插件清单里的 server 名）。 */
  name: string;
  transport: string;
  command?: string;
  args: string[];
  plugin: PluginInfo;
  running: boolean;
  toolsCount: number;
  error?: string;
}

/** 技能 → 所属插件 映射（依据插件清单的 components.skills）。 */
export function buildSkillOwnerMap(plugins: PluginInfo[]): Map<string, PluginInfo> {
  const map = new Map<string, PluginInfo>();
  for (const p of plugins) {
    for (const s of p.components.skills) {
      if (!map.has(s.name)) map.set(s.name, p);
    }
  }
  return map;
}

/** 从已安装（且启用）插件派生 MCP 条目；运行时信息优先取 plugin.runtime。 */
export function derivePluginMcps(plugins: PluginInfo[]): PluginMcpEntry[] {
  const out: PluginMcpEntry[] = [];
  for (const p of plugins) {
    for (const m of p.components.mcpServers) {
      const rt = p.runtime.mcpServers.find((r) => r.runtimeServerName === m.runtimeServerName);
      out.push({
        runtimeName: m.runtimeServerName,
        name: m.name,
        transport: m.transport,
        command: m.command,
        args: m.args || [],
        plugin: p,
        running: Boolean(rt?.running) && p.enabled,
        toolsCount: rt?.toolsCount ?? 0,
        error: rt?.error,
      });
    }
  }
  return out;
}

/** 插件来源/作用域标签文案。 */
export function pluginScopeLabel(p: PluginInfo): string {
  if (p.scope === "builtin") return "内置";
  if (p.scope === "workspace") return "工作区";
  return "全局";
}

/** 技能作用域标签文案。 */
export function skillScopeLabel(scope: SkillEntryScope): string {
  if (scope === "plugin") return "插件";
  if (scope === "global") return "全局";
  return "项目";
}

/** MCP 状态点样式与文案（对齐原型 status-dot run/stop/err）。 */
export function mcpStatus(
  enabled: boolean,
  running: boolean,
  error?: string
): { cls: "run" | "stop" | "err"; txt: string } {
  if (error) return { cls: "err", txt: "连接失败" };
  if (!enabled) return { cls: "stop", txt: "已停止" };
  if (running) return { cls: "run", txt: "运行中" };
  return { cls: "stop", txt: "已停止" };
}

/** 全局 MCP server 的展示描述（无 desc 字段，回退到连接信息）。 */
export function mcpServerDesc(s: McpServer): string {
  if (s.transport === "http") return s.url || "HTTP MCP server";
  return `${s.command || ""} ${(s.args || []).join(" ")}`.trim() || "stdio MCP server";
}

/** 技能卡片来源标签：内置 / 全局 / 项目 / 插件·X / 市场。 */
export function skillSourceTag(
  s: Skill,
  owner?: PluginInfo
): { label: string; kind: "builtin" | "local" | "market" | "kind" } {
  if (s.scope === "plugin" && owner) return { label: `插件 · ${owner.displayName || owner.name}`, kind: "local" };
  if (s.scope === "global") return { label: "全局", kind: "builtin" };
  if (s.scope === "project") return { label: "项目", kind: "local" };
  return { label: "市场", kind: "market" };
}
