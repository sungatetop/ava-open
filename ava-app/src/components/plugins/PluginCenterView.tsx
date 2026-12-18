// 插件中心统一入库视图（对齐 plugin-center-unified-mockup 原型）：
// 侧边栏单入口，页内 Tab 切换 插件 / 技能 / MCP；
// 主页（分组列表 + 标签筛选 + 搜索）、详情页（插件 / 技能 / MCP）、已安装管理页（启停 / 卸载）。
import { useEffect, useMemo, useState } from "react";
import { AlertTriangle } from "lucide-react";
import { mcpApi } from "../../api/mcp";
import { pluginsApi } from "../../api/plugins";
import { skillsApi } from "../../api/skills";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { AddMcpModal } from "../mcp/AddMcpModal";
import { ImportSkillModal } from "../skills/ImportSkillModal";
import type { McpServer } from "../../types/mcp";
import type { PluginInfo } from "../../types/plugin";
import type { Skill, SkillHubDetail, SkillScope, SkillSquareItem } from "../../types/skill";
import {
  PluginCenterDetailTarget,
  PluginCenterMode,
  PluginCenterTab,
  buildSkillOwnerMap,
  derivePluginMcps,
} from "./pluginCenterData";
import {
  McpDetailTarget,
  McpDetailView,
  PluginDetail,
  SkillDetailView,
} from "./PluginCenterDetail";
import { InstalledPage } from "./PluginCenterInstalled";
import { PluginCenterHeader } from "./PluginCenterHeader";
import { PluginCenterSkeleton } from "./PluginCenterSkeleton";
import { McpsTab, PluginsTab, SkillsTab } from "./PluginCenterTabs";
import {
  EMPTY_SKILL_FORM,
  HubDetailModal,
  SkillDocModal,
  SkillFormModal,
  type SkillForm,
} from "./PluginCenterModals";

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

  /** chip 切换：同时把视图拉回主页（详情页里点 chip 应回列表）。 */
  const selectChip = (name: string) => {
    setChip(name);
    setMode("home");
  };

  /** 空态一键清除：重置 chip 与搜索词。 */
  const clearFilters = () => {
    setChip("全部");
    setSearch("");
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

    return (
      <div className="h-full overflow-y-auto custom-scrollbar">
        <PluginCenterHeader
          tab={tab}
          chip={chip}
          search={search}
          counts={counts}
          onTab={switchTab}
          onSearch={setSearch}
          onSearchSubmit={() => void searchHub(search)}
          onAddMcp={() => setAddMcpOpen(true)}
          onImportSkill={() => setImportSkillOpen(true)}
          onCreateSkill={() => {
            setEditingSkill(null);
            setSkillForm(EMPTY_SKILL_FORM);
            setSkillFormOpen(true);
          }}
          onManage={() => setMode("installed")}
        />

        {/* 内容区 */}
        <div className="px-8 pb-10 pt-4">
          {tab === "plugins" && (
            <PluginsTab
              installed={installed}
              allPlugins={allPlugins}
              installedIds={installedIds}
              busy={busy}
              chip={chip}
              search={search}
              onChip={selectChip}
              onClear={clearFilters}
              onOpen={(p) => openDetail({ kind: "plugin", id: p.id })}
              onToggle={togglePlugin}
              onUninstall={(p) => setRemoveTarget(p)}
              onInstall={(p) => setInstallTarget(p)}
            />
          )}
          {tab === "skills" && (
            <SkillsTab
              skills={skills}
              squareUninstalled={squareUninstalled}
              skillOwner={skillOwner}
              busy={busy}
              chip={chip}
              search={search}
              hubTotal={hubTotal}
              hubSkills={hubSkills}
              hubQuery={hubQuery}
              hubLoading={hubLoading}
              hubError={hubError}
              onChip={selectChip}
              onClear={clearFilters}
              onRetryHub={() => void searchHub(search)}
              onOpenSkill={(s) => openDetail({ kind: "skill", id: s.name })}
              onToggleSkill={toggleSkill}
              onEditSkill={openEditSkill}
              onDeleteSkill={(s) => setSkillRemoveTarget(s)}
              onInstallSquare={(s) => setSkillInstallTarget({ item: s, fromHub: false })}
              onOpenHub={(s) => void openHubDetail(s)}
              onInstallHub={(s) => setSkillInstallTarget({ item: s, fromHub: true })}
            />
          )}
          {tab === "mcps" && (
            <McpsTab
              mcps={mcps}
              pluginMcps={pluginMcps}
              busy={busy}
              chip={chip}
              search={search}
              onChip={selectChip}
              onClear={clearFilters}
              onOpenGlobal={(m) => m.name && openDetail({ kind: "mcp", id: m.name })}
              onToggleGlobal={toggleGlobalMcp}
              onEditGlobal={openEditMcp}
              onDeleteGlobal={(m) => setMcpRemoveTarget(m)}
              onOpenPluginMcp={(m) => openDetail({ kind: "mcp", id: m.runtimeName })}
              onTogglePluginMcp={(m) => togglePlugin(m.plugin)}
            />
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
        <HubDetailModal
          item={hubDetailItem}
          detail={hubDetail}
          loading={hubDetailLoading}
          installed={!!hubDetail && skills.some((x) => x.name === hubDetail.slug)}
          installing={!!hubDetail && busy === `skill-install:${hubDetail.slug}`}
          onInstall={() => {
            if (hubDetailItem) {
              setSkillInstallTarget({ item: hubDetailItem, fromHub: true });
              setHubDetailItem(null);
              setHubDetail(null);
            }
          }}
          onClose={() => {
            setHubDetailItem(null);
            setHubDetail(null);
          }}
        />

        {/* 新建 / 编辑技能 */}
        <SkillFormModal
          isOpen={skillFormOpen}
          editing={editingSkill}
          form={skillForm}
          busy={busy === "skill-form"}
          onChange={setSkillForm}
          onSave={saveSkill}
          onClose={() => {
            setSkillFormOpen(false);
            setEditingSkill(null);
            setSkillForm(EMPTY_SKILL_FORM);
          }}
        />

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
        <SkillDocModal target={docTarget} onClose={() => setDocTarget(null)} />
      </>
    );
  }
}
