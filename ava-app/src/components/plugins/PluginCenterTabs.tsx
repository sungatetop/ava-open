// 插件中心三个 Tab 的渲染：插件 / 技能（含 SkillHub 远端市场）/ MCP。
// 从 PluginCenterView 抽出（P1-2 文件规模治理）：原先是闭包内 render 函数，
// 依赖外层 30+ 个 state；现改为显式 props，只做「筛选 + 渲染 + 回调」。
import { AlertTriangle, Search } from "lucide-react";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillSquareItem } from "../../types/skill";
import { PluginMcpEntry, mcpStatus } from "./pluginCenterData";
import { GlobalMcpCard, HubSkillCard, PluginCard, PluginMcpCard, SkillCard, SquareSkillCard } from "./PluginCenterCards";
import { GROUP_CNT } from "./pluginCenterUi";

/** chip 筛选条：点击同时把视图切回主页（详情页里点 chip 应回列表）。 */
export function Chips({
  defs,
  active,
  onSelect,
}: {
  defs: Array<{ name: string; n?: number }>;
  active: string;
  onSelect: (name: string) => void;
}) {
  return (
    <div className="mb-2 flex flex-wrap items-center gap-2">
      {defs.map((c) => (
        <button key={c.name} className={`chip ${active === c.name ? "active" : ""}`} onClick={() => onSelect(c.name)}>
          {c.name}
          {c.n != null && <span className="c">{c.n}</span>}
        </button>
      ))}
    </div>
  );
}

/** 空态：无匹配项 + 一键清除筛选。 */
export function EmptyState({ onClear }: { onClear: () => void }) {
  return (
    <div className="empty-state">
      <div className="es-ico">
        <Search size={20} />
      </div>
      <div className="es-title">未找到匹配项</div>
      <div className="es-sub">试试其他关键词，或清除筛选条件</div>
      <button className="btn btn-secondary" onClick={onClear}>
        清除搜索与筛选
      </button>
    </div>
  );
}

/** 按关键词匹配多个字段（空关键词视为全匹配）。 */
function makeMatch(search: string) {
  const q = search.trim().toLowerCase();
  return (...fields: Array<string | undefined | null>) =>
    !q || fields.some((f) => (f || "").toLowerCase().includes(q));
}

export function PluginsTab({
  installed,
  allPlugins,
  installedIds,
  busy,
  chip,
  search,
  onChip,
  onClear,
  onOpen,
  onToggle,
  onUninstall,
  onInstall,
}: {
  installed: PluginInfo[];
  allPlugins: PluginInfo[];
  installedIds: Set<string>;
  busy: string | null;
  chip: string;
  search: string;
  onChip: (name: string) => void;
  onClear: () => void;
  onOpen: (p: PluginInfo) => void;
  onToggle: (p: PluginInfo) => void;
  onUninstall: (p: PluginInfo) => void;
  onInstall: (p: PluginInfo) => void;
}) {
  const match = makeMatch(search);
  const installedList = installed.filter((p) => match(p.name, p.displayName, p.description));
  const marketList = allPlugins.filter((p) => !installedIds.has(p.id)).filter((p) => match(p.name, p.displayName, p.description));

  const grid = (items: PluginInfo[]) => (
    <div className="card-grid">
      {items.map((p) => (
        <PluginCard
          key={p.id}
          plugin={p}
          installed={installedIds.has(p.id)}
          busy={busy}
          onOpen={() => onOpen(p)}
          onToggle={() => onToggle(p)}
          onUninstall={() => onUninstall(p)}
          onInstall={() => onInstall(p)}
        />
      ))}
    </div>
  );

  let body: React.ReactNode;
  if (chip === "已安装") body = installedList.length ? grid(installedList) : <EmptyState onClear={onClear} />;
  else if (chip === "市场可装") body = marketList.length ? grid(marketList) : <EmptyState onClear={onClear} />;
  else if (chip === "全部") {
    if (!installedList.length && !marketList.length) body = <EmptyState onClear={onClear} />;
    else
      body = (
        <>
          {installedList.length > 0 && (
            <>
              <div className="group-title">
                已安装 <span className={GROUP_CNT}>{installedList.length}</span>
              </div>
              {grid(installedList)}
            </>
          )}
          {marketList.length > 0 && (
            <>
              <div className="group-title">
                市场可装 <span className={GROUP_CNT}>{marketList.length}</span>
              </div>
              {grid(marketList)}
            </>
          )}
        </>
      );
  } else body = <EmptyState onClear={onClear} />;

  return (
    <>
      <Chips
        defs={[
          { name: "全部", n: allPlugins.length },
          { name: "已安装", n: installed.length },
          { name: "市场可装", n: Math.max(0, allPlugins.length - installed.length) },
        ]}
        active={chip}
        onSelect={onChip}
      />
      <div className="mt-3">{body}</div>
    </>
  );
}

export function SkillsTab({
  skills,
  squareUninstalled,
  skillOwner,
  busy,
  chip,
  search,
  hubTotal,
  hubSkills,
  hubQuery,
  hubLoading,
  hubError,
  onChip,
  onClear,
  onRetryHub,
  onOpenSkill,
  onToggleSkill,
  onEditSkill,
  onDeleteSkill,
  onInstallSquare,
  onOpenHub,
  onInstallHub,
}: {
  skills: Skill[];
  squareUninstalled: SkillSquareItem[];
  skillOwner: Map<string, PluginInfo>;
  busy: string | null;
  chip: string;
  search: string;
  hubTotal: number;
  hubSkills: SkillSquareItem[] | null;
  hubQuery: string;
  hubLoading: boolean;
  hubError: string | null;
  onChip: (name: string) => void;
  onClear: () => void;
  onRetryHub: () => void;
  onOpenSkill: (s: Skill) => void;
  onToggleSkill: (s: Skill) => void;
  onEditSkill: (s: Skill) => void;
  onDeleteSkill: (s: Skill) => void;
  onInstallSquare: (s: SkillSquareItem) => void;
  onOpenHub: (s: SkillSquareItem) => void;
  onInstallHub: (s: SkillSquareItem) => void;
}) {
  const match = makeMatch(search);

  const skillChips = [
    { name: "全部", n: skills.length + squareUninstalled.length },
    { name: "全局", n: skills.filter((s) => s.scope === "global").length },
    { name: "项目", n: skills.filter((s) => s.scope === "project").length },
    { name: "插件提供", n: skills.filter((s) => s.scope === "plugin").length },
    { name: "已启用", n: skills.filter((s) => s.enabled).length },
    { name: "SkillHub", n: hubTotal || undefined },
  ];

  const renderSkillCard = (s: Skill) => (
    <SkillCard
      key={s.name}
      skill={s}
      owner={skillOwner.get(s.name)}
      busy={busy}
      onOpen={() => onOpenSkill(s)}
      onToggle={() => onToggleSkill(s)}
      onEdit={() => onEditSkill(s)}
      onDelete={() => onDeleteSkill(s)}
    />
  );

  /** 本地技能视图（目录 + 本地广场可装；SkillHub 远端市场见下方分支）。 */
  const renderLocalSkills = () => {
    const filtered = skills.filter((s) => {
      if (chip === "全局" && s.scope !== "global") return false;
      if (chip === "项目" && s.scope !== "project") return false;
      if (chip === "插件提供" && s.scope !== "plugin") return false;
      if (chip === "已启用" && !s.enabled) return false;
      return match(s.name, s.description);
    });
    const filteredSquare = squareUninstalled.filter((s) => match(s.name, s.description));

    if (chip === "全部") {
      if (!filtered.length && !filteredSquare.length) return <EmptyState onClear={onClear} />;
      return (
        <>
          {filtered.length > 0 && (
            <>
              <div className="group-title">
                技能目录 <span className={GROUP_CNT}>{filtered.length}</span>
              </div>
              <div className="card-grid">{filtered.map(renderSkillCard)}</div>
            </>
          )}
          {filteredSquare.length > 0 && (
            <>
              <div className="group-title">
                广场可装 <span className={GROUP_CNT}>{filteredSquare.length}</span>
              </div>
              <div className="card-grid">
                {filteredSquare.map((s) => (
                  <SquareSkillCard key={s.name} item={s} busy={busy} onInstall={() => onInstallSquare(s)} />
                ))}
              </div>
            </>
          )}
        </>
      );
    }
    return filtered.length ? <div className="card-grid">{filtered.map(renderSkillCard)}</div> : <EmptyState onClear={onClear} />;
  };

  /** SkillHub 远端市场（腾讯 skillhub.cn，服务端代理）。 */
  const renderHubTab = () => {
    let body: React.ReactNode;
    if (hubLoading) {
      body = (
        <div className="empty-state">
          <div className="es-title">SkillHub 检索中…</div>
        </div>
      );
    } else if (hubError) {
      body = (
        <div className="empty-state">
          <div className="es-ico">
            <AlertTriangle size={20} />
          </div>
          <div className="es-title">SkillHub 暂时不可用</div>
          <div className="es-sub max-w-[480px] break-words">{hubError}</div>
          <button className="btn btn-secondary" onClick={onRetryHub}>
            重试
          </button>
        </div>
      );
    } else if (!hubSkills?.length) {
      body = (
        <div className="empty-state">
          <div className="es-ico">
            <Search size={20} />
          </div>
          <div className="es-title">{hubQuery ? "未找到匹配的 SkillHub 技能" : "SkillHub 暂无技能"}</div>
          <div className="es-sub">{hubQuery ? "换个关键词，或清空搜索查看热门技能" : "稍后再来看看"}</div>
        </div>
      );
    } else {
      body = (
        <div className="card-grid">
          {hubSkills.map((s) => (
            <HubSkillCard
              key={s.slug}
              item={s}
              installed={skills.some((x) => x.name === s.slug)}
              installing={busy === `skill-install:${s.slug}`}
              onOpen={() => onOpenHub(s)}
              onInstall={() => onInstallHub(s)}
            />
          ))}
        </div>
      );
    }
    return (
      <>
        <div className="mb-2 text-12 text-[var(--color-text-tertiary)]">
          腾讯 SkillHub 开源技能市场 · {hubQuery ? `关键词「${hubQuery}」` : "热门技能"}
          {hubTotal > 0 ? ` · 共 ${hubTotal} 个` : ""} · 顶部搜索框输入关键词后回车检索
        </div>
        <div className="mt-3">{body}</div>
      </>
    );
  };

  return (
    <>
      <Chips defs={skillChips} active={chip} onSelect={onChip} />
      <div className="mt-3">{chip === "SkillHub" ? renderHubTab() : renderLocalSkills()}</div>
    </>
  );
}

export function McpsTab({
  mcps,
  pluginMcps,
  busy,
  chip,
  search,
  onChip,
  onClear,
  onOpenGlobal,
  onToggleGlobal,
  onEditGlobal,
  onDeleteGlobal,
  onOpenPluginMcp,
  onTogglePluginMcp,
}: {
  mcps: McpServer[];
  pluginMcps: PluginMcpEntry[];
  busy: string | null;
  chip: string;
  search: string;
  onChip: (name: string) => void;
  onClear: () => void;
  onOpenGlobal: (m: McpServer) => void;
  onToggleGlobal: (m: McpServer) => void;
  onEditGlobal: (m: McpServer) => void;
  onDeleteGlobal: (m: McpServer) => void;
  onOpenPluginMcp: (m: PluginMcpEntry) => void;
  onTogglePluginMcp: (m: PluginMcpEntry) => void;
}) {
  const match = makeMatch(search);
  const filteredGlobal = mcps.filter((m) => match(m.name, m.transport, m.url, m.command));
  const filteredPlugin = pluginMcps.filter((m) =>
    match(m.name, m.runtimeName, m.plugin.displayName || m.plugin.name, m.transport)
  );

  const globalCard = (m: McpServer) => (
    <GlobalMcpCard
      key={m.name}
      server={m}
      busy={busy}
      onOpen={() => onOpenGlobal(m)}
      onToggle={() => onToggleGlobal(m)}
      onEdit={() => onEditGlobal(m)}
      onDelete={() => onDeleteGlobal(m)}
    />
  );
  const pluginCard = (m: PluginMcpEntry) => (
    <PluginMcpCard
      key={m.runtimeName}
      entry={m}
      busy={busy}
      onOpen={() => onOpenPluginMcp(m)}
      onToggle={() => onTogglePluginMcp(m)}
    />
  );

  const countByStatus = (cls: "run" | "stop" | "err"): number =>
    mcps.filter((m) => mcpStatus(m.enabled !== false, m.enabled !== false).cls === cls).length +
    pluginMcps.filter((m) => mcpStatus(m.plugin.enabled, m.running, m.error).cls === cls).length;

  let body: React.ReactNode;
  if (chip === "全部") {
    if (!filteredGlobal.length && !filteredPlugin.length) body = <EmptyState onClear={onClear} />;
    else
      body = (
        <>
          {filteredGlobal.length > 0 && (
            <>
              <div className="group-title">
                全局配置 <span className={GROUP_CNT}>{filteredGlobal.length}</span>
              </div>
              <div className="card-grid">{filteredGlobal.map(globalCard)}</div>
            </>
          )}
          {filteredPlugin.length > 0 && (
            <>
              <div className="group-title">
                插件自带 <span className={GROUP_CNT}>{filteredPlugin.length}</span>
              </div>
              <div className="card-grid">{filteredPlugin.map(pluginCard)}</div>
            </>
          )}
        </>
      );
  } else if (chip === "全局配置") {
    body = filteredGlobal.length ? <div className="card-grid">{filteredGlobal.map(globalCard)}</div> : <EmptyState onClear={onClear} />;
  } else if (chip === "插件自带") {
    body = filteredPlugin.length ? <div className="card-grid">{filteredPlugin.map(pluginCard)}</div> : <EmptyState onClear={onClear} />;
  } else if (chip === "运行中" || chip === "异常") {
    const glob = filteredGlobal.filter((m) => {
      const st = mcpStatus(m.enabled !== false, m.enabled !== false);
      return chip === "运行中" ? st.cls === "run" : st.cls === "err";
    });
    const plug = filteredPlugin.filter((m) => {
      const st = mcpStatus(m.plugin.enabled, m.running, m.error);
      return chip === "运行中" ? st.cls === "run" : st.cls === "err";
    });
    body =
      glob.length || plug.length ? (
        <div className="card-grid">
          {glob.map(globalCard)}
          {plug.map(pluginCard)}
        </div>
      ) : (
        <EmptyState onClear={onClear} />
      );
  } else body = <EmptyState onClear={onClear} />;

  return (
    <>
      <Chips
        defs={[
          { name: "全部", n: mcps.length + pluginMcps.length },
          { name: "全局配置", n: mcps.length },
          { name: "插件自带", n: pluginMcps.length },
          { name: "运行中", n: countByStatus("run") },
          { name: "异常", n: countByStatus("err") },
        ]}
        active={chip}
        onSelect={onChip}
      />
      <div className="mt-3">{body}</div>
    </>
  );
}
