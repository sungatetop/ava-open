// 插件中心详情页（插件 / 技能 / MCP），对齐 plugin-center-unified-mockup 原型骨架：
// 返回条 + 头部信息/操作 + 描述条 + 分区清单（组件 / 文档 / 连接信息 / 工具清单）。
import { useEffect, useState } from "react";
import {
  ArrowLeft,
  BookOpen,
  Bot,
  FileText,
  Package,
  Pencil,
  Plus,
  Server,
  Trash2,
  Zap,
} from "lucide-react";
import { mcpApi } from "../../api/mcp";
import { pluginsApi } from "../../api/plugins";
import { skillsApi } from "../../api/skills";
import { useToastStore } from "../../store/toastStore";
import { Markdown } from "../common/Markdown";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillDetail } from "../../types/skill";
import {
  PluginMcpEntry,
  mcpServerDesc,
  mcpStatus,
  pluginScopeLabel,
} from "./pluginCenterData";

/** 启停开关（原型 switch：role=switch + aria-checked，事件不冒泡到卡片）。 */
export function ToggleSwitch({
  on,
  label,
  disabled,
  onClick,
}: {
  on: boolean;
  label: string;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      className={`switch ${on ? "on" : ""}`}
    />
  );
}

function DetailShell({
  crumb,
  onBack,
  children,
}: {
  crumb: React.ReactNode;
  onBack: () => void;
  children: React.ReactNode;
}) {
  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className="back-bar">
        <button className="back-btn" onClick={onBack}>
          <ArrowLeft /> 返回插件中心
        </button>
        <span className="breadcrumb">{crumb}</span>
      </div>
      <div className="flex-1 overflow-y-auto custom-scrollbar">{children}</div>
    </div>
  );
}

function GroupSection({ title, count, children }: { title: string; count?: number; children: React.ReactNode }) {
  return (
    <div>
      <div className="group-title">
        {title} {count != null && <span className="g-cnt">{count}</span>}
      </div>
      {children}
    </div>
  );
}

function SectionPanel({
  icon,
  title,
  sub,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  sub?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="section-panel">
      <div className="section-header">
        <div className="section-icon">{icon}</div>
        <h3>{title}</h3>
        {sub && <span className="section-sub">{sub}</span>}
      </div>
      <div className="section-body">{children}</div>
    </div>
  );
}

/* ══════════ 插件详情 ══════════ */

export function PluginDetail({
  plugin,
  installed,
  busy,
  onBack,
  onToggle,
  onUninstall,
  onInstall,
  onOpenSkillDoc,
}: {
  plugin: PluginInfo;
  installed: boolean;
  busy: boolean;
  onBack: () => void;
  onToggle: () => void;
  onUninstall: () => void;
  onInstall: () => void;
  onOpenSkillDoc: (name: string) => void;
}) {
  const [doc, setDoc] = useState<string | null>(null);

  useEffect(() => {
    pluginsApi
      .document(plugin.id)
      .then((r) => setDoc(r.content))
      .catch(() => setDoc(null));
  }, [plugin.id]);

  return (
    <DetailShell crumb={`插件 / ${plugin.displayName || plugin.name}`} onBack={onBack}>
      <div className="detail-header">
        <div className="detail-icon">
          {plugin.icon ? <span>{plugin.icon}</span> : <Package size={26} />}
        </div>
        <div className="detail-header-info">
          <h2>
            {plugin.displayName || plugin.name}
            {installed && <span className="version text-12">v{plugin.version}</span>}
          </h2>
          <div className="detail-badges">
            <span className="card-tag source-square">{pluginScopeLabel(plugin)}</span>
            {plugin.author?.name && <span className="card-tag capability">{plugin.author.name}</span>}
            {plugin.license && <span className="card-tag capability">{plugin.license}</span>}
            {plugin.keywords.slice(0, 4).map((k) => (
              <span key={k} className="card-tag capability">{k}</span>
            ))}
          </div>
        </div>
        <div className="detail-actions">
          {installed ? (
            <>
              <span className="text-12 text-[var(--color-text-tertiary)]">
                {plugin.enabled ? "已启用" : "已停用"}
              </span>
              <ToggleSwitch
                on={plugin.enabled}
                disabled={busy}
                label={`${plugin.name} ${plugin.enabled ? "停用" : "启用"}`}
                onClick={onToggle}
              />
              <button className="btn btn-danger btn-sm" onClick={onUninstall}>
                <Trash2 size={13} /> 卸载
              </button>
            </>
          ) : (
            <button className="btn btn-primary btn-sm" disabled={busy} onClick={onInstall}>
              <Plus size={13} /> 安装插件
            </button>
          )}
        </div>
      </div>

      <div className="pc-desc-box">{plugin.description}</div>

      <div className="detail-body flex flex-col gap-6">
        {plugin.components.skills.length > 0 && (
          <GroupSection title="技能" count={plugin.components.skills.length}>
            <div className="cap-list">
              {plugin.components.skills.map((s) => (
                <div
                  key={s.name}
                  className="cap-item cursor-pointer"
                  role="button"
                  tabIndex={0}
                  aria-label={`查看 ${s.name} 的 SKILL.md`}
                  onClick={() => onOpenSkillDoc(s.name)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onOpenSkillDoc(s.name);
                    }
                  }}
                >
                  <div className="cap-icon-sm skill">
                    <BookOpen size={13} />
                  </div>
                  <div className="cap-info">
                    <div className="cap-name font-mono">{s.title || s.name}</div>
                    <div className="cap-desc">{s.description || s.path}</div>
                  </div>
                  <span className="card-tag capability">{plugin.enabled ? "已并入技能目录" : "插件已停用"}</span>
                  <span className="card-tag source-square">SKILL.md →</span>
                </div>
              ))}
            </div>
          </GroupSection>
        )}

        {plugin.components.mcpServers.length > 0 && (
          <GroupSection title="MCP Servers" count={plugin.components.mcpServers.length}>
            <div className="cap-list">
              {plugin.components.mcpServers.map((m) => (
                <div key={m.runtimeServerName} className="cap-item">
                  <div className="cap-icon-sm mcp">
                    <Server size={13} />
                  </div>
                  <div className="cap-info">
                    <div className="cap-name">{m.name}</div>
                    <div className="cap-desc font-mono">{m.runtimeServerName}</div>
                  </div>
                  <span className="card-tag capability">{m.transport}</span>
                  <span className={`card-tag ${plugin.enabled ? "source-local" : "capability"}`}>
                    {plugin.enabled ? "已并入注册表" : "插件已停用"}
                  </span>
                </div>
              ))}
            </div>
          </GroupSection>
        )}

        {plugin.components.agents.length > 0 && (
          <GroupSection title="Agents" count={plugin.components.agents.length}>
            <div className="cap-list">
              {plugin.components.agents.map((a) => (
                <div key={a.name} className="cap-item">
                  <div className="cap-icon-sm connector">
                    <Bot size={13} />
                  </div>
                  <div className="cap-info">
                    <div className="cap-name">{a.name}</div>
                    <div className="cap-desc">{a.description || a.path}</div>
                  </div>
                  <span className="card-tag capability">mention 可唤起</span>
                </div>
              ))}
            </div>
          </GroupSection>
        )}

        {plugin.components.resources.length > 0 && (
          <GroupSection title="资源" count={plugin.components.resources.length}>
            <div className="cap-list">
              {plugin.components.resources.map((r) => (
                <div key={r.name} className="cap-item">
                  <div className="cap-icon-sm resource">
                    <FileText size={13} />
                  </div>
                  <div className="cap-info">
                    <div className="cap-name">{r.name}</div>
                    <div className="cap-desc">{r.path}</div>
                  </div>
                </div>
              ))}
            </div>
          </GroupSection>
        )}

        <SectionPanel icon={<BookOpen size={15} />} title="说明文档">
          {doc ? (
            <Markdown content={doc} />
          ) : (
            <p className="text-12 text-[var(--color-text-tertiary)]">暂无文档</p>
          )}
        </SectionPanel>
      </div>
    </DetailShell>
  );
}

/* ══════════ 技能详情 ══════════ */

export function SkillDetailView({
  skill,
  owner,
  busy,
  onBack,
  onToggle,
  onEdit,
  onDelete,
  onOpenOwner,
}: {
  skill: Skill;
  owner?: PluginInfo;
  busy: boolean;
  onBack: () => void;
  onToggle: () => void;
  onEdit: () => void;
  onDelete: () => void;
  onOpenOwner: () => void;
}) {
  const { addToast } = useToastStore();
  const [detail, setDetail] = useState<SkillDetail | null>(null);

  useEffect(() => {
    skillsApi
      .get(skill.name)
      .then(setDetail)
      .catch((err) => addToast("error", "加载 SKILL.md 失败", String(err)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [skill.name]);

  const sourceLabel = owner
    ? `插件 · ${owner.displayName || owner.name}`
    : skill.scope === "global"
      ? "全局技能"
      : "项目技能";

  return (
    <DetailShell crumb={`技能 / ${skill.name}`} onBack={onBack}>
      <div className="detail-header">
        <div className="detail-icon">
          <Zap size={26} />
        </div>
        <div className="detail-header-info">
          <h2 className="font-mono text-18">{skill.name}</h2>
          <div className="detail-badges">
            <span className="card-tag source-square">{sourceLabel}</span>
            {skill.origin === "skill-learning" && <span className="card-tag source-builtin">自动学习</span>}
            <span className={`card-tag ${skill.enabled ? "source-local" : "capability"}`}>
              {skill.enabled ? "已启用" : "已停用"}
            </span>
          </div>
        </div>
        <div className="detail-actions">
          <span className="text-12 text-[var(--color-text-tertiary)]">
            {skill.enabled ? "已启用" : "已停用"}
          </span>
          <ToggleSwitch
            on={skill.enabled}
            disabled={busy}
            label={`技能 ${skill.name} ${skill.enabled ? "停用" : "启用"}`}
            onClick={onToggle}
          />
          {!owner && (
            <>
              <button className="btn btn-ghost btn-sm" onClick={onEdit}>
                <Pencil size={13} /> 编辑
              </button>
              <button className="btn btn-danger btn-sm" onClick={onDelete}>
                <Trash2 size={13} /> 删除
              </button>
            </>
          )}
        </div>
      </div>

      {skill.description && <div className="pc-desc-box">{skill.description}</div>}

      <div className="detail-body flex flex-col gap-6">
        <SectionPanel
          icon={<BookOpen size={15} />}
          title="SKILL.md"
          sub={owner ? `plugins/${owner.id}/skills/${skill.name}/SKILL.md` : `skills/${skill.name}/SKILL.md`}
        >
          {detail?.instructions ? (
            <Markdown content={detail.instructions} />
          ) : (
            <p className="text-12 text-[var(--color-text-tertiary)]">
              {detail ? "（无指令内容）" : "加载中…"}
            </p>
          )}
        </SectionPanel>

        {owner && (
          <GroupSection title="所属插件">
            <div className="cap-list">
              <div
                className="cap-item cursor-pointer"
                role="button"
                tabIndex={0}
                aria-label={`查看插件 ${owner.displayName || owner.name} 详情`}
                onClick={onOpenOwner}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onOpenOwner();
                  }
                }}
              >
                <div className="cap-icon-sm mcp">
                  <Package size={13} />
                </div>
                <div className="cap-info">
                  <div className="cap-name">
                    {owner.displayName || owner.name}
                    <span className="version">v{owner.version}</span>
                  </div>
                  <div className="cap-desc">点击查看插件详情（组件清单 / 启停 / 卸载）</div>
                </div>
                <span className="card-tag source-square">查看 →</span>
              </div>
            </div>
          </GroupSection>
        )}
      </div>
    </DetailShell>
  );
}

/* ══════════ MCP 详情 ══════════ */

export type McpDetailTarget =
  | { kind: "global"; server: McpServer }
  | { kind: "plugin"; entry: PluginMcpEntry };

export function McpDetailView({
  target,
  busy,
  onBack,
  onToggle,
  onOpenOwner,
  onEdit,
  onDelete,
}: {
  target: McpDetailTarget;
  busy: boolean;
  onBack: () => void;
  onToggle: () => void;
  onOpenOwner: () => void;
  onEdit?: () => void;
  onDelete?: () => void;
  }) {
  const [tools, setTools] = useState<Array<{ name: string; description?: string }> | null>(null);
  const [toolsLoading, setToolsLoading] = useState(false);

  const isPlugin = target.kind === "plugin";
  const server = target.kind === "global" ? target.server : null;
  const entry = target.kind === "plugin" ? target.entry : null;
  const queryName = (server?.name || entry?.runtimeName) ?? "";
  const name = server?.name || entry?.name || queryName;
  const transport = server?.transport || entry?.transport || "?";
  const enabled = isPlugin ? Boolean(entry?.plugin.enabled) : server?.enabled !== false;
  const status = isPlugin
    ? mcpStatus(enabled, Boolean(entry?.running), entry?.error)
    : mcpStatus(enabled, enabled);

  useEffect(() => {
    let alive = true;
    setTools(null);
    setToolsLoading(true);
    mcpApi
      .tools(queryName)
      .then((r) => {
        if (alive) setTools(r.tools || []);
      })
      .catch(() => {
        if (alive) setTools(null);
      })
      .finally(() => {
        if (alive) setToolsLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [queryName]);

  const toggleLabel = `MCP ${name} ${enabled ? "停用" : "启用"}`;

  return (
    <DetailShell crumb={`MCP / ${name}`} onBack={onBack}>
      <div className="detail-header">
        <div className="detail-icon">
          <Server size={26} />
        </div>
        <div className="detail-header-info">
          <h2>{name}</h2>
          <div className="detail-badges">
            {isPlugin ? (
              <span className="card-tag source-square">插件 · {entry?.plugin.displayName || entry?.plugin.name}</span>
            ) : (
              <span className="card-tag source-square">全局配置</span>
            )}
            <span className="card-tag capability">{transport}</span>
            <span className={`status-dot ${status.cls}`}>{status.txt}</span>
          </div>
        </div>
        <div className="detail-actions">
          <span className="text-12 text-[var(--color-text-tertiary)]">
            {enabled ? "已启用" : "已停用"}
          </span>
          <ToggleSwitch on={enabled} disabled={busy} label={toggleLabel} onClick={onToggle} />
          {!isPlugin && onEdit && (
            <button className="btn btn-ghost btn-sm" onClick={onEdit}>
              <Pencil size={13} /> 编辑
            </button>
          )}
          {!isPlugin && onDelete && (
            <button className="btn btn-danger btn-sm" onClick={onDelete}>
              <Trash2 size={13} /> 删除
            </button>
          )}
        </div>
      </div>

      {server && <div className="pc-desc-box">{mcpServerDesc(server)}</div>}
      {entry?.error && <div className="pc-desc-box text-[var(--color-error)]">{entry.error}</div>}

      <div className="detail-body flex flex-col gap-6">
        <div>
          <div className="group-title">连接信息</div>
          <div className="kv-list">
            <div className="kv-row">
              <span className="k">传输方式</span>
              <span className="v">{transport}</span>
            </div>
            <div className="kv-row">
              <span className="k">{transport === "http" ? "端点 URL" : "启动命令"}</span>
              <span className="v font-mono">
                {server
                  ? transport === "http"
                    ? server.url || "-"
                    : `${server.command || ""} ${(server.args || []).join(" ")}`.trim() || "-"
                  : `${entry?.command || ""} ${(entry?.args || []).join(" ")}`.trim() || "由插件托管"}
              </span>
            </div>
            <div className="kv-row">
              <span className="k">运行时名称</span>
              <span className="v font-mono">{queryName}</span>
            </div>
          </div>
        </div>

        <div>
          <div className="group-title">
            工具清单 <span className="g-cnt">{tools ? tools.length : isPlugin ? entry?.toolsCount || 0 : ""}</span>
          </div>
          {toolsLoading ? (
            <div className="cap-list">
              <div className="cap-item">
                <div className="cap-info">
                  <div className="cap-desc">加载工具列表中…</div>
                </div>
              </div>
            </div>
          ) : tools && tools.length > 0 ? (
            <div className="cap-list">
              {tools.map((t, i) => (
                <div key={`${t.name}-${i}`} className="cap-item">
                  <div className="cap-icon-sm tool">
                    <Zap size={13} />
                  </div>
                  <div className="cap-info">
                    <div className="cap-name font-mono">{t.name}</div>
                    {t.description && <div className="cap-desc">{t.description}</div>}
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <div className="cap-list">
              <div className="cap-item">
                <div className="cap-info">
                  <div className="cap-desc">
                    {isPlugin && (entry?.toolsCount ?? 0) > 0
                      ? `运行时共 ${entry?.toolsCount} 个工具（注册表命名空间 ${queryName}）`
                      : "暂无工具清单"}
                  </div>
                </div>
              </div>
            </div>
          )}
        </div>

        {isPlugin && entry && (
          <div>
            <div className="group-title">所属插件</div>
            <div className="cap-list">
              <div
                className="cap-item cursor-pointer"
                role="button"
                tabIndex={0}
                aria-label={`查看插件 ${entry.plugin.displayName || entry.plugin.name} 详情`}
                onClick={onOpenOwner}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onOpenOwner();
                  }
                }}
              >
                <div className="cap-icon-sm mcp">
                  <Package size={13} />
                </div>
                <div className="cap-info">
                  <div className="cap-name">
                    {entry.plugin.displayName || entry.plugin.name}
                    <span className="version">v{entry.plugin.version}</span>
                  </div>
                  <div className="cap-desc">点击查看插件详情（组件清单 / 启停 / 卸载）</div>
                </div>
                <span className="card-tag source-square">查看 →</span>
              </div>
            </div>
          </div>
        )}
      </div>
    </DetailShell>
  );
}
