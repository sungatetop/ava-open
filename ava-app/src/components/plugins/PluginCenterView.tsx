// 插件中心统一入库视图（对齐 plugin-center-unified-mockup 原型）：
// 侧边栏单入口，页内 Tab 切换 插件 / 技能 / MCP；
// 主页（分组列表 + 标签筛选 + 搜索）、详情页（插件 / 技能 / MCP）、已安装管理页（启停 / 卸载）。
import { Fragment, useEffect, useMemo, useState } from "react";
import { AlertTriangle, Download, ExternalLink, Info, Package, Pause, Pencil, Play, Plus, Search, Server, Settings, ShieldCheck, Star, Trash2, Upload, Zap } from "lucide-react";
import { mcpApi } from "../../api/mcp";
import { pluginsApi } from "../../api/plugins";
import { skillsApi } from "../../api/skills";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { Markdown } from "../common/Markdown";
import { Tooltip } from "../common/Tooltip";
import { AddMcpModal } from "../mcp/AddMcpModal";
import { ImportSkillModal } from "../skills/ImportSkillModal";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillHubDetail, SkillHubSecurityReport, SkillScope, SkillSquareItem } from "../../types/skill";
import {
  PluginCenterDetailTarget,
  PluginCenterMode,
  PluginCenterTab,
  PluginMcpEntry,
  buildSkillOwnerMap,
  derivePluginMcps,
  mcpServerDesc,
  mcpStatus,
  pluginScopeLabel,
  skillScopeLabel,
} from "./pluginCenterData";
import {
  McpDetailTarget,
  McpDetailView,
  PluginDetail,
  SkillDetailView,
  ToggleSwitch,
} from "./PluginCenterDetail";

const TABS: Array<{ id: PluginCenterTab; label: string; icon: React.ReactNode }> = [
  { id: "plugins", label: "插件", icon: <Package size={15} /> },
  { id: "skills", label: "技能", icon: <Zap size={15} /> },
  { id: "mcps", label: "MCP", icon: <Server size={15} /> },
];

/* ══════════ 统一卡片语言助手（对齐自动化/编排/团队页） ══════════ */

/** 卡片基座：radius-lg + hover 背景反馈 + 键盘可达 ring。 */
const CARD_BASE =
  "group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40";

/** hover 淡入操作组：display:none→flex 完全不占位（避免挤压文字竖排）。 */
const HOVER_ACTIONS = "hidden shrink-0 items-center gap-1 group-hover:flex group-focus-within:flex";

/** 管理页行内操作组：常驻显示（删除/卸载入口不藏在 hover 里），避免 hover 时 ToggleSwitch 水平跳动。 */
const ROW_ACTIONS = "flex shrink-0 items-center gap-1";

const ICON_BTN =
  "flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-50";
const ICON_BTN_DANGER =
  "flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)] disabled:opacity-50";
const INSTALL_BTN =
  "inline-flex h-[26px] items-center gap-1 rounded-md bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]";

/** 卡片标题：默认截断 + title 提示全文（hover 变行数会引起卡片内容竖向回流）。 */
const CARD_NAME =
  "min-w-0 truncate text-13 font-semibold leading-snug text-[var(--color-text-primary)]";

/** 版本徽标（accent 胶囊）。 */
const VER_BADGE =
  "shrink-0 rounded-full bg-[var(--color-accent-subtle)] px-1.5 py-px font-mono text-10 font-semibold tabular-nums text-[var(--color-accent)]";

/** 分组标题计数胶囊（对齐自动化页）。 */
const GROUP_CNT =
  "inline-flex h-[17px] items-center rounded-full bg-[var(--color-bg-active)] px-2 text-11 font-semibold tabular-nums text-[var(--color-text-tertiary)]";

/** 图标 tile 配色：tone 色；muted 表示灰（inline 注入规避 Tailwind 扫描器无法提取插值类名）。 */
function tileStyle(tone: string): React.CSSProperties {
  if (tone === "muted") return { background: "var(--color-bg-active)", color: "var(--color-text-quaternary)" };
  return { background: `var(--tone-${tone}-subtle)`, color: `var(--tone-${tone})` };
}

/** 插件作用域 → tile tone：内置蓝 / 工作区紫 / 全局青。 */
function scopeTone(p: PluginInfo): string {
  if (p.scope === "builtin") return "blue";
  if (p.scope === "workspace") return "violet";
  return "cyan";
}

/** MCP 状态 → tile tone：运行绿 / 失败红 / 其余灰。 */
function mcpTileTone(cls: "run" | "stop" | "err"): string {
  if (cls === "run") return "green";
  if (cls === "err") return "rose";
  return "muted";
}

/** MCP 状态点着色口径（对齐 mcpStatus 的 cls）。 */
const MCP_STATUS_COLOR: Record<"run" | "stop" | "err", string> = {
  run: "var(--tone-green)",
  stop: "var(--color-text-quaternary)",
  err: "var(--color-error)",
};

/** 双态状态文案：启用绿 / 停用·未安装灰。 */
function onOffStatus(on: boolean, onLabel: string, offLabel: string): { label: string; color: string } {
  return on
    ? { label: onLabel, color: "var(--tone-green)" }
    : { label: offLabel, color: "var(--color-text-quaternary)" };
}

/** SkillHub 计数展示（1.2k / 3.4w 简写，对齐上游广场习惯）。 */
function formatHubCount(n: number): string {
  if (n >= 10000) return `${(n / 10000).toFixed(1)}w`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

/** SkillHub 详情弹窗内容：元信息 / 统计 / 安全报告 / 概述与安装入口。 */
function HubDetailBody({
  detail,
  installed,
  installing,
  onInstall,
}: {
  detail: SkillHubDetail;
  installed: boolean;
  installing: boolean;
  onInstall: () => void;
}) {
  const allReports: Array<{ key: "keen" | "sanbu"; label: string; report?: SkillHubSecurityReport | null }> = [
    { key: "keen", label: "科恩实验室", report: detail.securityReports?.keen },
    { key: "sanbu", label: "云鼎实验室", report: detail.securityReports?.sanbu },
  ];
  const reports = allReports.filter((r) => r.report?.statusText);
  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-3">
        <div
          className="flex h-11 w-11 shrink-0 items-center justify-center rounded-sm"
          style={tileStyle(detail.source === "enterprise" ? "muted" : "cyan")}
        >
          {detail.iconUrl ? (
            <img src={detail.iconUrl} alt="" className="h-7 w-7 rounded-sm object-contain" />
          ) : (
            <Download size={20} />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-15 font-semibold text-[var(--color-text-primary)]">{detail.displayName}</span>
            {detail.version && <span className={VER_BADGE}>v{detail.version}</span>}
            {detail.verified && (
              <span className="flex items-center gap-0.5 text-11 font-semibold text-[var(--tone-green)]">
                <ShieldCheck size={13} /> 已认证
              </span>
            )}
            <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("violet")}>
              {detail.source === "enterprise" ? "企业源" : "社区"}
            </span>
          </div>
          <div className="mt-0.5 truncate font-mono text-11 text-[var(--color-text-quaternary)]">
            {detail.namespace?.canonicalName || `@${detail.slug}`}
          </div>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-12 font-medium tabular-nums text-[var(--color-text-tertiary)]">
        <span className="flex items-center gap-1">
          <Download size={13} /> {formatHubCount(detail.downloads)}
        </span>
        <span className="flex items-center gap-1">
          <Star size={13} /> {formatHubCount(detail.stars)}
        </span>
        <span>安装 {formatHubCount(detail.installs)}</span>
        {detail.owner && <span>作者 {detail.owner}</span>}
        {detail.publisherName && <span>发布 {detail.publisherName}</span>}
        {detail.category && (
          <span className="rounded-full px-2 py-px text-10 font-semibold" style={tileStyle("cyan")}>
            {detail.category}
          </span>
        )}
      </div>

      {reports.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 rounded-md bg-[var(--color-bg-active)] px-3 py-2 text-11">
          <span className="font-semibold text-[var(--color-text-secondary)]">安全扫描</span>
          {reports.map(({ key, label, report }) => (
            <Tooltip key={key} content={report?.statusText} variant="multiline" side="top">
              <a
                href={report?.reportUrl || "#"}
                target="_blank"
                rel="noreferrer"
                className="flex items-center gap-1 font-medium"
                style={{ color: report?.status === "benign" ? "var(--tone-green)" : "var(--tone-amber)" }}
              >
                <ShieldCheck size={12} /> {label} · {report?.statusText}
                {report?.reportUrl && <ExternalLink size={11} />}
              </a>
            </Tooltip>
          ))}
        </div>
      )}

      <p className="whitespace-pre-wrap text-13 leading-relaxed text-[var(--color-text-secondary)]">
        {detail.summary || "（无描述）"}
      </p>
      {detail.overviewMd && <Markdown content={detail.overviewMd} />}

      <div className="flex items-center justify-between border-t border-[var(--color-border-subtle)] pt-3">
        <a
          href={detail.hubUrl}
          target="_blank"
          rel="noreferrer"
          className="flex items-center gap-1 text-12 text-[var(--color-accent)] hover:underline"
        >
          上游主页 <ExternalLink size={12} />
        </a>
        {installed ? (
          <span className="text-12 font-semibold text-[var(--tone-green)]">已安装</span>
        ) : (
          <button className="btn btn-primary" disabled={installing} onClick={onInstall}>
            <Plus size={14} /> {installing ? "安装中…" : "安装"}
          </button>
        )}
      </div>
    </div>
  );
}

/** 状态行：彩点 + 着色文本 · 点分隔 sub（口径对齐团队页/自动化页 STATUS_META）。 */
function StatusLine({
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

interface SkillForm {
  name: string;
  description: string;
  instructions: string;
  scope: SkillScope;
}
const EMPTY_SKILL_FORM: SkillForm = { name: "", description: "", instructions: "", scope: "project" };

export function PluginCenterView() {
  const { addToast } = useToastStore();
  const [tab, setTab] = useState<PluginCenterTab>("plugins");
  const [mode, setMode] = useState<PluginCenterMode>("home");
  const [chip, setChip] = useState("全部");
  const [search, setSearch] = useState("");
  const [detail, setDetail] = useState<PluginCenterDetailTarget | null>(null);

  const [installed, setInstalled] = useState<PluginInfo[]>([]);
  const [builtin, setBuiltin] = useState<PluginInfo[]>([]);
  const [skills, setSkills] = useState<Skill[]>([]);
  const [square, setSquare] = useState<SkillSquareItem[]>([]);
  const [mcps, setMcps] = useState<McpServer[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [busy, setBusy] = useState<string | null>(null);
  const [installTarget, setInstallTarget] = useState<PluginInfo | null>(null);
  const [removeTarget, setRemoveTarget] = useState<PluginInfo | null>(null);
  /** 广场安装目标（fromHub 区分本地广场源与腾讯 SkillHub 远端源）。 */
  const [skillInstallTarget, setSkillInstallTarget] = useState<{ item: SkillSquareItem; fromHub: boolean } | null>(null);
  /** SkillHub 远端市场：热门/搜索结果、详情与加载态（null = 尚未拉取，进 chip 懒加载）。 */
  const [hubSkills, setHubSkills] = useState<SkillSquareItem[] | null>(null);
  const [hubTotal, setHubTotal] = useState(0);
  const [hubQuery, setHubQuery] = useState("");
  const [hubLoading, setHubLoading] = useState(false);
  const [hubError, setHubError] = useState<string | null>(null);
  const [hubDetailItem, setHubDetailItem] = useState<SkillSquareItem | null>(null);
  const [hubDetail, setHubDetail] = useState<SkillHubDetail | null>(null);
  const [hubDetailLoading, setHubDetailLoading] = useState(false);
  const [skillFormOpen, setSkillFormOpen] = useState(false);
  const [editingSkill, setEditingSkill] = useState<Skill | null>(null);
  const [skillForm, setSkillForm] = useState<SkillForm>(EMPTY_SKILL_FORM);
  const [skillRemoveTarget, setSkillRemoveTarget] = useState<Skill | null>(null);
  const [mcpRemoveTarget, setMcpRemoveTarget] = useState<McpServer | null>(null);
  const [addMcpOpen, setAddMcpOpen] = useState(false);
  const [editingMcp, setEditingMcp] = useState<McpServer | null>(null);
  const [importSkillOpen, setImportSkillOpen] = useState(false);
  const [docTarget, setDocTarget] = useState<{ name: string; path: string; content: string } | null>(null);

  const load = async () => {
    setLoading(true);
    try {
      const [inst, bult, skillList, squareList, mcpList] = await Promise.all([
        pluginsApi.list(),
        pluginsApi.listBuiltin(),
        skillsApi.list(),
        skillsApi.listSquare(),
        mcpApi.list(),
      ]);
      setInstalled(inst.plugins || []);
      setBuiltin(bult.plugins || []);
      setSkills(skillList.skills || []);
      setSquare(squareList.skills || []);
      setMcps(mcpList.servers || []);
      setLoadError(null);
    } catch (err) {
      // Promise.all 全有或全无：失败时数据为空，渲染错误态（而非误导读成"暂无内容"的空态）
      setLoadError(String(err));
    } finally {
      setLoading(false);
    }
  };

  // 仅首挂载拉取一次（load 为组件内稳定流程函数，刻意不进依赖）
  useEffect(() => {
    load();
  }, []);

  /* ══════════ 派生数据 ══════════ */
  const installedIds = useMemo(() => new Set(installed.map((p) => p.id)), [installed]);
  const allPlugins = useMemo(() => {
    const ids = installedIds;
    return [...installed, ...builtin.filter((b) => !ids.has(b.id))];
  }, [installed, builtin, installedIds]);
  const pluginsById = useMemo(() => new Map(allPlugins.map((p) => [p.id, p])), [allPlugins]);
  const skillOwner = useMemo(() => buildSkillOwnerMap(installed), [installed]);
  const pluginMcps = useMemo(() => derivePluginMcps(installed), [installed]);
  const squareUninstalled = useMemo(
    () => square.filter((s) => !skills.some((x) => x.name === s.name)),
    [square, skills]
  );

  const q = search.trim().toLowerCase();
  const match = (...fields: Array<string | undefined | null>) =>
    !q || fields.some((f) => (f || "").toLowerCase().includes(q));

  /* ══════════ 动作 ══════════ */
  const togglePlugin = async (p: PluginInfo) => {
    if (!installedIds.has(p.id)) return;
    setBusy(`plugin:${p.id}`);
    try {
      await pluginsApi.setEnabled(p.id, !p.enabled);
      setInstalled((list) => list.map((x) => (x.id === p.id ? { ...x, enabled: !p.enabled } : x)));
      addToast("success", !p.enabled ? "已启用" : "已停用", p.displayName || p.name);
    } catch (err) {
      addToast("error", "操作失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const installPlugin = async (p: PluginInfo, scope: "global" | "workspace") => {
    setBusy(`install:${p.id}`);
    try {
      await pluginsApi.installBuiltin(p.name, scope);
      addToast("success", "安装成功", `${p.displayName || p.name} 已安装并启用`);
      setInstallTarget(null);
      await load();
    } catch (err) {
      addToast("error", "安装失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const uninstallPlugin = async () => {
    if (!removeTarget) return;
    const target = removeTarget;
    setBusy(`plugin:${target.id}`);
    try {
      await pluginsApi.remove(target.id);
      addToast("success", "已卸载", target.displayName || target.name);
      setRemoveTarget(null);
      if (detail?.kind === "plugin" && detail.id === target.id) {
        setDetail(null);
        setMode("home");
      }
      await load();
    } catch (err) {
      addToast("error", "卸载失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const toggleSkill = async (s: Skill) => {
    setBusy(`skill:${s.name}`);
    try {
      await skillsApi.setEnabled(s.name, !s.enabled);
      setSkills((list) => list.map((x) => (x.name === s.name ? { ...x, enabled: !s.enabled } : x)));
    } catch (err) {
      addToast("error", "操作失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const removeSkill = async () => {
    if (!skillRemoveTarget) return;
    const name = skillRemoveTarget.name;
    setBusy(`skill:${name}`);
    try {
      await skillsApi.remove(name);
      addToast("success", "已删除技能", name);
      setSkillRemoveTarget(null);
      if (detail?.kind === "skill" && detail.id === name) {
        setDetail(null);
        setMode("home");
      }
      await load();
    } catch (err) {
      addToast("error", "删除失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const saveSkill = async () => {
    setBusy("skill-form");
    try {
      if (editingSkill) {
        await skillsApi.update(editingSkill.name, {
          description: skillForm.description,
          instructions: skillForm.instructions,
        });
        addToast("success", "已更新技能", "");
      } else {
        await skillsApi.create({
          name: skillForm.name,
          description: skillForm.description,
          instructions: skillForm.instructions,
          scope: skillForm.scope,
        });
        addToast("success", "已创建技能", "");
      }
      setSkillFormOpen(false);
      setEditingSkill(null);
      setSkillForm(EMPTY_SKILL_FORM);
      if (mode === "detail") setMode("home");
      await load();
    } catch (err) {
      addToast("error", editingSkill ? "更新失败" : "创建失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  /** 安装广场技能（本地源复制 / SkillHub 远端下载导入），统一走作用域确认弹窗。 */
  const installSkill = async (item: SkillSquareItem, fromHub: boolean, scope: SkillScope) => {
    setBusy(`skill-install:${item.slug}`);
    try {
      if (fromHub) {
        await skillsApi.installHub(item.slug, item.namespace?.handle, scope);
      } else {
        await skillsApi.installSquare(item.name, scope);
      }
      addToast("success", "已安装技能", item.displayName || item.name);
      setSkillInstallTarget(null);
      await load();
    } catch (err) {
      addToast("error", "安装失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  /** SkillHub 检索（空关键词 = 热门列表，按下载量降序）。 */
  const searchHub = async (q: string) => {
    setHubLoading(true);
    setHubError(null);
    try {
      const r = await skillsApi.searchHub(q.trim() || null, 1, 24);
      setHubSkills(r.skills || []);
      setHubTotal(r.total || 0);
      setHubQuery(q.trim());
    } catch (err) {
      setHubSkills([]);
      setHubTotal(0);
      setHubError(String(err));
    } finally {
      setHubLoading(false);
    }
  };

  /** SkillHub 详情（安全报告 / 统计 / 发布者）。 */
  const openHubDetail = async (item: SkillSquareItem) => {
    setHubDetailItem(item);
    setHubDetail(null);
    setHubDetailLoading(true);
    try {
      const d = await skillsApi.hubDetail(item.slug, item.namespace?.handle);
      setHubDetail(d);
    } catch (err) {
      addToast("error", "加载 SkillHub 详情失败", String(err));
      setHubDetailItem(null);
    } finally {
      setHubDetailLoading(false);
    }
  };

  // 首次进入 SkillHub 视图懒加载热门列表。
  useEffect(() => {
    if (tab === "skills" && chip === "SkillHub" && hubSkills === null && !hubLoading) {
      void searchHub("");
    }
  }, [tab, chip, hubSkills, hubLoading]);

  const toggleGlobalMcp = async (s: McpServer) => {
    const name = s.name!;
    setBusy(`mcp:${name}`);
    const next = s.enabled === false;
    try {
      await mcpApi.update(name, { enabled: next });
      setMcps((list) => list.map((x) => (x.name === name ? { ...x, enabled: next } : x)));
    } catch (err) {
      addToast("error", "操作失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const removeGlobalMcp = async () => {
    if (!mcpRemoveTarget?.name) return;
    const name = mcpRemoveTarget.name;
    setBusy(`mcp:${name}`);
    try {
      await mcpApi.remove(name);
      addToast("success", "已删除", name);
      setMcpRemoveTarget(null);
      if (detail?.kind === "mcp" && detail.id === name) {
        setDetail(null);
        setMode("home");
      }
      await load();
    } catch (err) {
      addToast("error", "删除失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const openDetail = (target: PluginCenterDetailTarget) => {
    setDetail(target);
    setMode("detail");
  };

  const openSkillDoc = async (name: string) => {
    const owner = skillOwner.get(name);
    try {
      const d = await skillsApi.get(name);
      setDocTarget({
        name,
        path: owner ? `plugins/${owner.id}/skills/${name}/SKILL.md` : `skills/${name}/SKILL.md`,
        content: d.instructions || "",
      });
    } catch (err) {
      addToast("error", "加载 SKILL.md 失败", String(err));
    }
  };

  const openEditSkill = (s: Skill) => {
    setEditingSkill(s);
    setSkillForm({ name: s.name, description: s.description || "", instructions: "", scope: s.scope === "global" ? "global" : "project" });
    setSkillFormOpen(true);
    skillsApi
      .get(s.name)
      .then((d) => setSkillForm((f) => ({ ...f, instructions: d.instructions || "" })))
      .catch(() => {});
  };

  const openEditMcp = (s: McpServer) => {
    setEditingMcp(s);
    setAddMcpOpen(true);
  };

  const switchTab = (next: PluginCenterTab) => {
    setTab(next);
    setChip("全部");
    setSearch("");
    setMode("home");
    setDetail(null);
  };

  /* ══════════ 渲染 ══════════ */
  if (loading) {
    return <PluginCenterSkeleton />;
  }

  if (loadError) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="empty-state">
          <div className="es-ico">
            <AlertTriangle size={20} />
          </div>
          <div className="es-title">加载失败</div>
          <div className="es-sub max-w-[480px] break-words">{loadError}</div>
          <button className="btn btn-secondary" onClick={load}>
            重试
          </button>
        </div>
      </div>
    );
  }

  if (mode === "detail" && detail) {
    if (detail.kind === "plugin") {
      const p = pluginsById.get(detail.id);
      if (p) {
        return (
          <>
            <PluginDetail
              plugin={p}
              installed={installedIds.has(p.id)}
              busy={busy === `plugin:${p.id}` || busy === `install:${p.id}`}
              onBack={() => setMode("home")}
              onToggle={() => togglePlugin(p)}
              onUninstall={() => setRemoveTarget(p)}
              onInstall={() => setInstallTarget(p)}
              onOpenSkillDoc={openSkillDoc}
            />
            {renderModals()}
          </>
        );
      }
    } else if (detail.kind === "skill") {
      const s = skills.find((x) => x.name === detail.id);
      if (s) {
        return (
          <>
            <SkillDetailView
              skill={s}
              owner={skillOwner.get(s.name)}
              busy={busy === `skill:${s.name}`}
              onBack={() => setMode("home")}
              onToggle={() => toggleSkill(s)}
              onEdit={() => openEditSkill(s)}
              onDelete={() => setSkillRemoveTarget(s)}
              onOpenOwner={() => {
                const owner = skillOwner.get(s.name);
                if (owner) openDetail({ kind: "plugin", id: owner.id });
              }}
            />
            {renderModals()}
          </>
        );
      }
    } else if (detail.kind === "mcp") {
      const globalServer = mcps.find((m) => m.name === detail.id);
      const entry = pluginMcps.find((m) => m.runtimeName === detail.id);
      const target: McpDetailTarget | null = globalServer
        ? { kind: "global", server: globalServer }
        : entry
          ? { kind: "plugin", entry }
          : null;
      if (target) {
        return (
          <>
            <McpDetailView
              target={target}
              busy={busy === `mcp:${detail.id}`}
              onBack={() => setMode("home")}
              onToggle={() =>
                target.kind === "global" ? toggleGlobalMcp(target.server) : togglePlugin(target.entry.plugin)
              }
              onOpenOwner={() =>
                target.kind === "plugin" && openDetail({ kind: "plugin", id: target.entry.plugin.id })
              }
              onEdit={target.kind === "global" ? () => openEditMcp(target.server) : undefined}
              onDelete={target.kind === "global" ? () => setMcpRemoveTarget(target.server) : undefined}
            />
            {renderModals()}
          </>
        );
      }
    }
    // 目标不存在（已被卸载/删除）：回主页
  }

  if (mode === "installed") {
    return (
      <>
        <InstalledPage
          plugins={installed}
          skills={skills}
          skillOwner={skillOwner}
          mcps={mcps}
          pluginMcps={pluginMcps}
          busy={busy}
          onBack={() => setMode("home")}
          onOpenDetail={openDetail}
          onTogglePlugin={togglePlugin}
          onUninstallPlugin={(p) => setRemoveTarget(p)}
          onToggleSkill={toggleSkill}
          onEditSkill={openEditSkill}
          onDeleteSkill={(s) => setSkillRemoveTarget(s)}
          onToggleGlobalMcp={toggleGlobalMcp}
          onTogglePluginMcp={(entry) => togglePlugin(entry.plugin)}
          onEditGlobalMcp={openEditMcp}
          onRemoveGlobalMcp={(s) => setMcpRemoveTarget(s)}
        />
        {renderModals()}
      </>
    );
  }

  return (
    <>
      {renderHome()}
      {renderModals()}
    </>
  );

  /* ══════════ 主页 ══════════ */
  function renderHome() {
    const counts: Record<PluginCenterTab, number> = {
      plugins: allPlugins.length,
      skills: skills.length + squareUninstalled.length,
      mcps: mcps.length + pluginMcps.length,
    };
    const searchPlaceholder: Record<PluginCenterTab, string> = {
      plugins: "搜索插件…",
      skills: "搜索技能名称或描述…",
      mcps: "搜索 MCP Server…",
    };

    return (
      <div className="h-full overflow-y-auto custom-scrollbar">
        {/* 头部 */}
        <div className="flex items-start gap-4 px-8 pt-7">
          <div>
            <h1 className="text-22 font-semibold tracking-tight text-[var(--color-text-primary)]">插件中心</h1>
            <p className="mt-1.5 text-13 text-[var(--color-text-secondary)]">
              插件、技能与 MCP 的统一入口：发现、安装、启用，扩展 Ava 的能力边界。
            </p>
          </div>
          <div className="ml-auto flex shrink-0 items-center gap-2.5">
            {tab === "mcps" && (
              <button className="btn btn-primary" onClick={() => setAddMcpOpen(true)}>
                <Plus size={14} /> 添加 Server
              </button>
            )}
            {tab === "skills" && (
              <>
                <button className="btn btn-secondary" onClick={() => setImportSkillOpen(true)}>
                  <Upload size={14} /> 导入技能
                </button>
                <button
                  className="btn btn-secondary"
                  onClick={() => {
                    setEditingSkill(null);
                    setSkillForm(EMPTY_SKILL_FORM);
                    setSkillFormOpen(true);
                  }}
                >
                  <Plus size={14} /> 新建技能
                </button>
              </>
            )}
            <button className="btn btn-ghost" onClick={() => setMode("installed")}>
              <Settings size={14} /> 管理
            </button>
          </div>
        </div>

        {/* Tab + 搜索 */}
        <div className="mt-4 border-b border-[var(--color-border-default)] px-8">
          <div className="flex items-center gap-1">
            {TABS.map((t) => (
              <button
                key={t.id}
                className={`tab-btn ${tab === t.id ? "active" : ""}`}
                onClick={() => switchTab(t.id)}
              >
                {t.icon} {t.label} <span className="tab-count">{counts[t.id]}</span>
              </button>
            ))}
            <div className="search-bar mb-2 ml-auto min-w-0">
              <Search size={15} />
              <input
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder={searchPlaceholder[tab]}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && tab === "skills" && chip === "SkillHub") {
                    void searchHub(search);
                  }
                }}
              />
            </div>
          </div>
        </div>

        {/* 内容区 */}
        <div className="px-8 pb-10 pt-4">
          {tab === "plugins" && renderPluginsTab()}
          {tab === "skills" && renderSkillsTab()}
          {tab === "mcps" && renderMcpsTab()}
        </div>
      </div>
    );
  }

  function renderChips(defs: Array<{ name: string; n?: number }>) {
    return (
      <div className="mb-2 flex flex-wrap items-center gap-2">
        {defs.map((c) => (
          <button
            key={c.name}
            className={`chip ${chip === c.name ? "active" : ""}`}
            onClick={() => {
              setChip(c.name);
              setMode("home");
            }}
          >
            {c.name}
            {c.n != null && <span className="c">{c.n}</span>}
          </button>
        ))}
      </div>
    );
  }

  function renderEmpty() {
    return (
      <div className="empty-state">
        <div className="es-ico">
          <Search size={20} />
        </div>
        <div className="es-title">未找到匹配项</div>
        <div className="es-sub">试试其他关键词，或清除筛选条件</div>
        <button
          className="btn btn-secondary"
          onClick={() => {
            setChip("全部");
            setSearch("");
          }}
        >
          清除搜索与筛选
        </button>
      </div>
    );
  }

  /* ══════════ 插件 Tab ══════════ */
  function renderPluginsTab() {
    const installedList = installed.filter((p) => match(p.name, p.displayName, p.description));
    const marketList = allPlugins.filter((p) => !installedIds.has(p.id)).filter((p) => match(p.name, p.displayName, p.description));

    const grid = (items: PluginInfo[]) => (
      <div className="card-grid">
        {items.map((p) => (
          <PluginCard key={p.id} plugin={p} />
        ))}
      </div>
    );

    let body: React.ReactNode;
    if (chip === "已安装") body = installedList.length ? grid(installedList) : renderEmpty();
    else if (chip === "市场可装") body = marketList.length ? grid(marketList) : renderEmpty();
    else if (chip === "全部") {
      if (!installedList.length && !marketList.length) body = renderEmpty();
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
    } else body = renderEmpty();

    return (
      <>
        {renderChips([
          { name: "全部", n: allPlugins.length },
          { name: "已安装", n: installed.length },
          { name: "市场可装", n: Math.max(0, allPlugins.length - installed.length) },
        ])}
        <div className="mt-3">{body}</div>
      </>
    );
  }

  function PluginCard({ plugin: p }: { plugin: PluginInfo }) {
    const isInstalled = installedIds.has(p.id);
    const st = isInstalled ? onOffStatus(p.enabled, "使用中", "已停用") : { label: "未安装", color: "var(--color-text-quaternary)" };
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
        onClick={() => openDetail({ kind: "plugin", id: p.id })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            openDetail({ kind: "plugin", id: p.id });
          }
        }}
      >
        <div className="flex items-start gap-3">
          <div
            className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm text-18 leading-none transition-transform group-hover:scale-105"
            style={tileStyle(isInstalled ? scopeTone(p) : "muted")}
          >
            {p.icon ? p.icon : <Package size={18} />}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 items-center gap-1.5">
              <Tooltip content={p.displayName || p.name} side="top" wrapperClassName="block min-w-0">
                <span className={`${CARD_NAME} block`}>{p.displayName || p.name}</span>
              </Tooltip>
              {isInstalled && <span className={VER_BADGE}>v{p.version}</span>}
            </div>
            <StatusLine color={st.color} label={st.label} sub={pluginScopeLabel(p)} />
          </div>
          {/* 未安装（市场可装）卡：安装是主 CTA，常驻显示不藏 hover（UX 报告 V3）；
              已安装卡的启停/卸载是次要操作，保持 hover 淡入避免挤压标题列。 */}
          <div className={isInstalled ? HOVER_ACTIONS : ROW_ACTIONS}>
            {isInstalled ? (
              <>
                <Tooltip content={p.enabled ? "停用" : "启用"} side="top">
                  <button
                    className={ICON_BTN}
                    aria-label={p.enabled ? "停用" : "启用"}
                    disabled={busy === `plugin:${p.id}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      togglePlugin(p);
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
                      setRemoveTarget(p);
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
                  setInstallTarget(p);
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

  /* ══════════ 技能 Tab ══════════ */
  function renderSkillsTab() {
    const skillChips = [
      { name: "全部", n: skills.length + squareUninstalled.length },
      { name: "全局", n: skills.filter((s) => s.scope === "global").length },
      { name: "项目", n: skills.filter((s) => s.scope === "project").length },
      { name: "插件提供", n: skills.filter((s) => s.scope === "plugin").length },
      { name: "已启用", n: skills.filter((s) => s.enabled).length },
      { name: "SkillHub", n: hubTotal || undefined },
    ];
    let body: React.ReactNode;
    if (chip === "SkillHub") {
      body = renderHubTab();
    } else {
      body = renderLocalSkills(chip);
    }
    return (
      <>
        {renderChips(skillChips)}
        <div className="mt-3">{body}</div>
      </>
    );
  }

  /** 本地技能视图（目录 + 本地广场可装；SkillHub 远端市场见 renderHubTab）。 */
  function renderLocalSkills(chip: string) {
    const filtered = skills.filter((s) => {
      if (chip === "全局" && s.scope !== "global") return false;
      if (chip === "项目" && s.scope !== "project") return false;
      if (chip === "插件提供" && s.scope !== "plugin") return false;
      if (chip === "已启用" && !s.enabled) return false;
      return match(s.name, s.description);
    });
    const filteredSquare = squareUninstalled.filter((s) => match(s.name, s.description));

    let body: React.ReactNode;
    if (chip === "全部") {
      if (!filtered.length && !filteredSquare.length) body = renderEmpty();
      else
        body = (
          <>
            {filtered.length > 0 && (
              <>
                <div className="group-title">
                  技能目录 <span className={GROUP_CNT}>{filtered.length}</span>
                </div>
                <div className="card-grid">
                  {filtered.map((s) => (
                    <SkillCard key={s.name} skill={s} />
                  ))}
                </div>
              </>
            )}
            {filteredSquare.length > 0 && (
              <>
                <div className="group-title">
                  广场可装 <span className={GROUP_CNT}>{filteredSquare.length}</span>
                </div>
                <div className="card-grid">
                  {filteredSquare.map((s) => (
                    <SquareSkillCard key={s.name} item={s} />
                  ))}
                </div>
              </>
            )}
          </>
        );
    } else {
      body = filtered.length ? (
        <div className="card-grid">
          {filtered.map((s) => (
            <SkillCard key={s.name} skill={s} />
          ))}
        </div>
      ) : (
        renderEmpty()
      );
    }
    return body;
  }

  /* ══════════ SkillHub 远端市场（腾讯 skillhub.cn，服务端代理） ══════════ */
  function renderHubTab() {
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
          <button className="btn btn-secondary" onClick={() => void searchHub(search)}>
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
            <HubSkillCard key={s.slug} item={s} />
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
  }

  /** SkillHub 市场卡片：下载量 / 星标 / 认证与来源徽章，点击进入远端详情。 */
  function HubSkillCard({ item: s }: { item: SkillSquareItem }) {
    const installed = skills.some((x) => x.name === s.slug);
    const installing = busy === `skill-install:${s.slug}`;
    return (
      <div
        className={CARD_BASE}
        role="button"
        tabIndex={0}
        aria-label={`SkillHub 技能 ${s.displayName || s.slug}，查看详情`}
        onClick={() => void openHubDetail(s)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            void openHubDetail(s);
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
                  setSkillInstallTarget({ item: s, fromHub: true });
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

  function SkillCard({ skill: s }: { skill: Skill }) {
    const owner = skillOwner.get(s.name);
    const st = onOffStatus(s.enabled, "已启用", "已停用");
    const source = owner ? `插件 · ${owner.displayName || owner.name}` : skillScopeLabel(s.scope);
    return (
      <div
        className={CARD_BASE}
        role="button"
        tabIndex={0}
        aria-label={`技能 ${s.name}，查看详情`}
        onClick={() => openDetail({ kind: "skill", id: s.name })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            openDetail({ kind: "skill", id: s.name });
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
                  toggleSkill(s);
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
                      openEditSkill(s);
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
                      setSkillRemoveTarget(s);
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

  function SquareSkillCard({ item: s }: { item: SkillSquareItem }) {
    return (
      <div
        className={CARD_BASE}
        role="button"
        tabIndex={0}
        aria-label={`安装技能 ${s.displayName || s.name}`}
        onClick={() => setSkillInstallTarget({ item: s, fromHub: false })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            setSkillInstallTarget({ item: s, fromHub: false });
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
                setSkillInstallTarget({ item: s, fromHub: false });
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

  /* ══════════ MCP Tab ══════════ */
  function renderMcpsTab() {
    const filteredGlobal = mcps.filter((m) => match(m.name, m.transport, m.url, m.command));
    const filteredPlugin = pluginMcps.filter((m) =>
      match(m.name, m.runtimeName, m.plugin.displayName || m.plugin.name, m.transport)
    );

    let body: React.ReactNode;
    if (chip === "全部") {
      if (!filteredGlobal.length && !filteredPlugin.length) body = renderEmpty();
      else
        body = (
          <>
            {filteredGlobal.length > 0 && (
              <>
                <div className="group-title">
                  全局配置 <span className={GROUP_CNT}>{filteredGlobal.length}</span>
                </div>
                <div className="card-grid">
                  {filteredGlobal.map((m) => (
                    <GlobalMcpCard key={m.name} server={m} />
                  ))}
                </div>
              </>
            )}
            {filteredPlugin.length > 0 && (
              <>
                <div className="group-title">
                  插件自带 <span className={GROUP_CNT}>{filteredPlugin.length}</span>
                </div>
                <div className="card-grid">
                  {filteredPlugin.map((m) => (
                    <PluginMcpCard key={m.runtimeName} entry={m} />
                  ))}
                </div>
              </>
            )}
          </>
        );
    } else if (chip === "全局配置") {
      body = filteredGlobal.length ? (
        <div className="card-grid">
          {filteredGlobal.map((m) => (
            <GlobalMcpCard key={m.name} server={m} />
          ))}
        </div>
      ) : (
        renderEmpty()
      );
    } else if (chip === "插件自带") {
      body = filteredPlugin.length ? (
        <div className="card-grid">
          {filteredPlugin.map((m) => (
            <PluginMcpCard key={m.runtimeName} entry={m} />
          ))}
        </div>
      ) : (
        renderEmpty()
      );
    } else if (chip === "运行中" || chip === "异常") {
      const glob = filteredGlobal.filter((m) => {
        const st = mcpStatus(m.enabled !== false, m.enabled !== false);
        return chip === "运行中" ? st.cls === "run" : st.cls === "err";
      });
      const plug = filteredPlugin.filter((m) => {
        const st = mcpStatus(m.plugin.enabled, m.running, m.error);
        return chip === "运行中" ? st.cls === "run" : st.cls === "err";
      });
      body = glob.length || plug.length ? (
        <div className="card-grid">
          {glob.map((m) => (
            <GlobalMcpCard key={m.name} server={m} />
          ))}
          {plug.map((m) => (
            <PluginMcpCard key={m.runtimeName} entry={m} />
          ))}
        </div>
      ) : (
        renderEmpty()
      );
    } else body = renderEmpty();

    return (
      <>
        {renderChips([
          { name: "全部", n: mcps.length + pluginMcps.length },
          { name: "全局配置", n: mcps.length },
          { name: "插件自带", n: pluginMcps.length },
          { name: "运行中", n: countMcpByStatus("run") },
          { name: "异常", n: countMcpByStatus("err") },
        ])}
        <div className="mt-3">{body}</div>
      </>
    );
  }

  function countMcpByStatus(cls: "run" | "stop" | "err"): number {
    const g = mcps.filter((m) => mcpStatus(m.enabled !== false, m.enabled !== false).cls === cls).length;
    const p = pluginMcps.filter((m) => mcpStatus(m.plugin.enabled, m.running, m.error).cls === cls).length;
    return g + p;
  }

  function GlobalMcpCard({ server: m }: { server: McpServer }) {
    const enabled = m.enabled !== false;
    const st = mcpStatus(enabled, enabled);
    return (
      <div
        className={CARD_BASE}
        role="button"
        tabIndex={0}
        aria-label={`MCP ${m.name}，查看详情`}
        onClick={() => m.name && openDetail({ kind: "mcp", id: m.name })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            if (m.name) openDetail({ kind: "mcp", id: m.name });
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
                  toggleGlobalMcp(m);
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
                  openEditMcp(m);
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
                  setMcpRemoveTarget(m);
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

  function PluginMcpCard({ entry: m }: { entry: PluginMcpEntry }) {
    const st = mcpStatus(m.plugin.enabled, m.running, m.error);
    return (
      <div
        className={CARD_BASE}
        role="button"
        tabIndex={0}
        aria-label={`MCP ${m.name}，查看详情`}
        onClick={() => openDetail({ kind: "mcp", id: m.runtimeName })}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            openDetail({ kind: "mcp", id: m.runtimeName });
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
                  togglePlugin(m.plugin);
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

  /* ══════════ 弹窗集合 ══════════ */
  function renderModals() {
    return (
      <>
        {/* 安装插件（选作用域） */}
        <Modal
          isOpen={!!installTarget}
          onClose={() => setInstallTarget(null)}
          title="安装插件"
          type="confirm"
          confirmText="安装到全局"
          secondaryConfirmText="安装到工作区"
          cancelText="取消"
          isLoading={!!installTarget && busy === `install:${installTarget.id}`}
          onConfirm={() => installTarget && installPlugin(installTarget, "global")}
          onSecondaryConfirm={() => installTarget && installPlugin(installTarget, "workspace")}
          message={`选择「${installTarget?.displayName || installTarget?.name}」的安装位置。全局安装对所有工作区生效；工作区安装仅对当前项目生效。`}
        />

        {/* 卸载插件确认 */}
        <Modal
          isOpen={!!removeTarget}
          onClose={() => setRemoveTarget(null)}
          title={`卸载 ${removeTarget?.displayName || removeTarget?.name || ""}`}
          type="warning"
          confirmText="卸载"
          isLoading={!!removeTarget && busy === `plugin:${removeTarget.id}`}
          onConfirm={uninstallPlugin}
          message={
            removeTarget
              ? `卸载后其提供的 ${removeTarget.components.skills.length} 个技能与 ${removeTarget.components.mcpServers.length} 个 MCP server 将同步从会话工具面移除` +
                (removeTarget.scope === "builtin" ? "；内置插件可随时重新安装。确定继续吗？" : "。该操作不可撤销，确定继续吗？")
              : null
          }
        />

        {/* 安装广场技能（本地广场 / SkillHub，选作用域） */}
        <Modal
          isOpen={!!skillInstallTarget}
          onClose={() => setSkillInstallTarget(null)}
          title={skillInstallTarget?.fromHub ? "安装 SkillHub 技能" : "安装技能"}
          type="confirm"
          confirmText="安装到全局"
          secondaryConfirmText="安装到项目"
          cancelText="取消"
          isLoading={
            !!skillInstallTarget && busy === `skill-install:${skillInstallTarget.item.slug}`
          }
          onConfirm={() =>
            skillInstallTarget && installSkill(skillInstallTarget.item, skillInstallTarget.fromHub, "global")
          }
          onSecondaryConfirm={() =>
            skillInstallTarget && installSkill(skillInstallTarget.item, skillInstallTarget.fromHub, "project")
          }
          message={`选择「${skillInstallTarget?.item.displayName || skillInstallTarget?.item.name}」的安装位置。全局技能对所有工作区可用；项目技能仅对当前工作区可用。${
            skillInstallTarget?.fromHub
              ? "SkillHub 技能将从上游下载安装包并自动启用。"
              : ""
          }`}
        />

        {/* SkillHub 技能详情（安全报告 / 统计 / 上游主页） */}
        <Modal
          isOpen={!!hubDetailItem}
          onClose={() => {
            setHubDetailItem(null);
            setHubDetail(null);
          }}
          title={hubDetail?.displayName || hubDetailItem?.displayName || hubDetailItem?.slug || "技能详情"}
          size="lg"
          hideFooter
        >
          {hubDetailLoading ? (
            <p className="py-6 text-center text-13 text-[var(--color-text-tertiary)]">加载详情中…</p>
          ) : hubDetail ? (
            <HubDetailBody
              detail={hubDetail}
              installed={skills.some((x) => x.name === hubDetail.slug)}
              installing={busy === `skill-install:${hubDetail.slug}`}
              onInstall={() => {
                if (hubDetailItem) {
                  setSkillInstallTarget({ item: hubDetailItem, fromHub: true });
                  setHubDetailItem(null);
                  setHubDetail(null);
                }
              }}
            />
          ) : null}
        </Modal>

        {/* 新建 / 编辑技能 */}
        <Modal
          isOpen={skillFormOpen}
          onClose={() => {
            setSkillFormOpen(false);
            setEditingSkill(null);
            setSkillForm(EMPTY_SKILL_FORM);
          }}
          title={editingSkill ? "编辑技能" : "新建技能"}
          size="lg"
          type="confirm"
          confirmText={editingSkill ? "保存" : "创建"}
          isLoading={busy === "skill-form"}
          onConfirm={saveSkill}
        >
          <div className="space-y-3">
            <div>
              <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">技能名</label>
              <input
                value={skillForm.name}
                disabled={!!editingSkill}
                onChange={(e) => setSkillForm((f) => ({ ...f, name: e.target.value }))}
                placeholder="skill-name"
                className="w-full field-sm px-3 py-2 text-13 disabled:opacity-50"
              />
            </div>
            <div>
              <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">描述</label>
              <input
                value={skillForm.description}
                onChange={(e) => setSkillForm((f) => ({ ...f, description: e.target.value }))}
                placeholder="技能用途与触发场景"
                className="w-full field-sm px-3 py-2 text-13"
              />
            </div>
            <div>
              <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">指令（SKILL.md 正文）</label>
              <textarea
                value={skillForm.instructions}
                onChange={(e) => setSkillForm((f) => ({ ...f, instructions: e.target.value }))}
                rows={8}
                placeholder="技能执行指令…"
                className="w-full field-sm px-3 py-2 font-mono text-13"
              />
            </div>
            {!editingSkill && (
              <div>
                <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">作用域</label>
                <div className="flex items-center gap-2">
                  {(["global", "project"] as SkillScope[]).map((sc) => (
                    <button
                      key={sc}
                      onClick={() => setSkillForm((f) => ({ ...f, scope: sc }))}
                      className={`rounded-sm border px-3 py-1.5 text-12 font-semibold transition-colors ${
                        skillForm.scope === sc
                          ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                          : "border-[var(--color-border-default)] text-[var(--color-text-tertiary)]"
                      }`}
                    >
                      {sc === "global" ? "全局" : "项目"}
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        </Modal>

        {/* 删除技能确认 */}
        <Modal
          isOpen={!!skillRemoveTarget}
          onClose={() => setSkillRemoveTarget(null)}
          title="删除技能"
          type="warning"
          confirmText="删除"
          isLoading={!!skillRemoveTarget && busy === `skill:${skillRemoveTarget.name}`}
          onConfirm={removeSkill}
          message={`确定删除技能「${skillRemoveTarget?.name}」吗？此操作不可撤销。`}
        />

        {/* 删除全局 MCP 确认 */}
        <Modal
          isOpen={!!mcpRemoveTarget}
          onClose={() => setMcpRemoveTarget(null)}
          title="删除 MCP Server"
          type="warning"
          confirmText="删除"
          isLoading={!!mcpRemoveTarget && busy === `mcp:${mcpRemoveTarget.name}`}
          onConfirm={removeGlobalMcp}
          message={`确定要删除「${mcpRemoveTarget?.name}」吗？此操作将断开并移除配置，不可撤销。`}
        />

        {/* 新增 / 编辑 MCP Server（编辑模式整体覆盖配置） */}
        <AddMcpModal
          isOpen={addMcpOpen}
          editing={editingMcp}
          onClose={() => {
            setAddMcpOpen(false);
            setEditingMcp(null);
          }}
          existingNames={mcps.map((s) => s.name || "")}
          onAdded={load}
        />

        {/* 从本地导入技能包（agentskills 规范 .zip / .skill） */}
        <ImportSkillModal
          isOpen={importSkillOpen}
          onClose={() => setImportSkillOpen(false)}
          onImported={load}
        />

        {/* SKILL.md 查看弹窗 */}
        <Modal
          isOpen={!!docTarget}
          onClose={() => setDocTarget(null)}
          title={`SKILL.md · ${docTarget?.name || ""}`}
          size="2xl"
          hideFooter
        >
          {docTarget && (
            <>
              <div className="mb-3 font-mono text-11 text-[var(--color-text-tertiary)]">{docTarget.path}</div>
              {docTarget.content ? (
                <Markdown content={docTarget.content} />
              ) : (
                <p className="text-12 text-[var(--color-text-tertiary)]">（无指令内容）</p>
              )}
            </>
          )}
        </Modal>
      </>
    );
  }
}

/* ══════════ 已安装管理页 ══════════ */

function InstalledPage({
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

/* ══════════ 首屏加载骨架 ══════════ */

/** 插件中心首屏加载骨架：对齐主页布局（标题块 + Tab/搜索行 + 卡片网格），animate-shimmer 扫光；
    reduced-motion 下由 index.css 全局降级为静止底色块。 */
function PluginCenterSkeleton() {
  return (
    <div className="h-full overflow-hidden" aria-hidden="true">
      <div className="px-8 pt-7">
        <div className="animate-shimmer h-6 w-36 rounded-sm" />
        <div className="animate-shimmer mt-3 h-3.5 w-96 max-w-full rounded-sm" />
      </div>
      <div className="mt-4 flex items-center gap-1 border-b border-[var(--color-border-default)] px-8 pb-2">
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="ml-auto mb-2 h-9 w-72 rounded-md" />
      </div>
      <div className="card-grid px-8 pb-10 pt-4">
        {Array.from({ length: 6 }, (_, i) => (
          <div
            key={i}
            className="surface-card"
          >
            <div className="flex items-center gap-3">
              <div className="animate-shimmer h-10 w-10 shrink-0 rounded-sm" />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="animate-shimmer h-3.5 w-2/3 rounded-sm" />
                <div className="animate-shimmer h-3 w-1/3 rounded-sm" />
              </div>
            </div>
            <div className="mt-3.5 space-y-1.5">
              <div className="animate-shimmer h-3 w-full rounded-sm" />
              <div className="animate-shimmer h-3 w-4/5 rounded-sm" />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
