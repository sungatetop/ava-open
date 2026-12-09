// 设置·模型引擎（「以模型为中心」主视图，设计文档 §5.1 + impl-plan §2.8 P1-g）：
// 单页无 Tab，自上而下四区——① 默认模型区 → ② 添加按钮 + 搜索 + kind 过滤 chips →
// ③ 平铺模型表格（内置/自定义来源分区 + 服务商分组级行动区）→ ④ 底部添加入口。
// 数据统一来自 catalog store（后端 models 表直出的 models[]）；P1-g-7 起经典供应商
// 视图退役（ProviderSidebar / ProviderDetails / ProviderEditModal 已删除）。
// 动作全部走模型级端点：POST/PATCH/DELETE /v1/models/{id}、POST /v1/models/{id}/test、
// PUT /v1/providers/{name}/key（组密钥）、DELETE /v1/providers/{name}（custom 行）。
import { useMemo, useState } from "react";
import { Building2, Cpu, Plus, Search, Sliders } from "lucide-react";
import type { ModelRecordDTO, ModelKind } from "../../../types/models";
import { ModelEditModal } from "./ModelEditModal";
import { AddModelModal } from "./AddModelModal";
import { ShareKeyModal } from "./ShareKeyModal";
import { ModelTable } from "./ModelTable";
import { ModelDetailPanel } from "./ModelDetailPanel";
import { ModelPolicyRow } from "./ModelPolicyRow";
import { useToastStore } from "../../../store/toastStore";
import { useAuthStore } from "../../../store/authStore";
import { filterByKinds, useModelCatalogStore, useProviderRows } from "../../../store/modelCatalogStore";
import { MODEL_KIND_ORDER, modelKindLabel } from "../../../utils/modelKindLabels";
import { Modal } from "../../common/Modal";
import { modelsApi } from "../../../api/models";
import type { PatchModelBody } from "../../../types/models";

interface ModelManagerProps {
  defaultModel: string;
  onReload: () => void;
}

export function ModelManager({ defaultModel, onReload }: ModelManagerProps) {
  const { addToast } = useToastStore();
  // 空内置分区引导（F2）：本地用户未接入企业广场时提示去企业登录。
  const authority = useAuthStore((s) => s.authority);
  const logout = useAuthStore((s) => s.logout);
  // 平铺模型记录（主视图数据形态）与服务商行（「服务商」列显示名）均来自 catalog store。
  const catalogModels = useModelCatalogStore((s) => s.models);
  const policy = useModelCatalogStore((s) => s.policy);
  const providerRows = useProviderRows();

  // 视图状态。
  const [searchQuery, setSearchQuery] = useState("");
  const [activeKinds, setActiveKinds] = useState<ModelKind[]>([]);
  const [detailRecord, setDetailRecord] = useState<ModelRecordDTO | null>(null);
  const [deleting, setDeleting] = useState<ModelRecordDTO | null>(null);
  const [editingRecord, setEditingRecord] = useState<ModelRecordDTO | null>(null);
  const [showAdd, setShowAdd] = useState(false);
  // 组级动作状态（P1-g-3）。
  const [shareKeyGroup, setShareKeyGroup] = useState<string | null>(null);
  const [deletingGroup, setDeletingGroup] = useState<{ name: string; builtin: boolean; models: ModelRecordDTO[] } | null>(null);
  const [groupBusy, setGroupBusy] = useState(false);
  // 组级「刷新目录」进行中的组名（P1-5）。
  const [syncingGroup, setSyncingGroup] = useState<string | null>(null);

  const setDefault = async (providerModel: string) => {
    try {
      await modelsApi.setDefault(providerModel);
      addToast("success", "已设为默认", `默认模型已切换为 ${providerModel}。`);
      onReload();
    } catch (err) {
      addToast("error", "设置失败", String(err));
    }
  };

  /** 模型级连通性测试（P1-d-2）：生效配置 + 该模型密钥，结构化 toast。 */
  const testModel = async (record: ModelRecordDTO) => {
    try {
      const res = await modelsApi.testModel(record.id);
      if (!res.ok) {
        addToast("error", "校验失败", res.error || `模型 ${record.modelId} 不可用。`);
        onReload();
        return;
      }
      const latency = res.latency_ms != null ? `${(res.latency_ms / 1000).toFixed(1)}s` : "-";
      const responded = res.responded_model || res.model_id || record.modelId;
      const probed = res.probed?.length ? ` · 已探测：${res.probed.join("、")}` : "";
      addToast(
        "success",
        "校验通过",
        `响应模型：${responded} · 延迟 ${latency} · 生效协议 ${res.effective?.protocol ?? "-"} · Key ${res.api_key_masked || "未配置"}${probed}`,
      );
      onReload();
    } catch (err) {
      addToast("error", "校验失败", String(err instanceof Error ? err.message : err));
    }
  };

  /** 组级「刷新目录」（P1-5）：POST /v1/providers/{name}/sync，upsert 只增改不删，
   *  本地覆盖（base_url/协议/密钥/启停）不受影响。 */
  const syncGroup = async (name: string) => {
    setSyncingGroup(name);
    try {
      const res = await modelsApi.syncProviderModels(name);
      addToast(
        "success",
        "目录已刷新",
        `${providerLabelOf(name)}：新增 ${res.added} 条、更新 ${res.updated} 条，共 ${res.total} 条。`,
      );
      onReload();
    } catch (err) {
      addToast("error", "刷新目录失败", String(err instanceof Error ? err.message : err));
    } finally {
      setSyncingGroup(null);
    }
  };

  /** 模型级删除（P1-c-3）：后端连带清退默认策略与创作默认（响应计数透出）。 */
  const removeModel = async (record: ModelRecordDTO) => {
    try {
      const res = await modelsApi.deleteModel(record.id);
      const extras: string[] = [];
      if (res.affected_policies?.length) extras.push(`清退策略：${res.affected_policies.join("、")}`);
      if (res.creative_defaults_purged) extras.push(`清理创作默认 ${res.creative_defaults_purged} 项`);
      addToast("success", "已删除", `模型 ${record.modelId} 已移除。${extras.join("；")}`);
      setDeleting(null);
      onReload();
    } catch (err) {
      addToast("error", "删除失败", String(err instanceof Error ? err.message : err));
    }
  };

  /** 模型级 PATCH 保存（P1-g-5）：只提交编辑弹窗算出的白名单 diff。 */
  const saveModelEdit = async (record: ModelRecordDTO, patch: PatchModelBody) => {
    try {
      await modelsApi.patchModel(record.id, patch);
      addToast("success", "已保存", `模型 ${record.modelId} 的配置已更新。`);
      setEditingRecord(null);
      onReload();
    } catch (err) {
      addToast("error", "保存失败", String(err instanceof Error ? err.message : err));
    }
  };

  /** 行内启用开关（P1-g-5）：PATCH enabled。 */
  const toggleEnabled = async (record: ModelRecordDTO) => {
    try {
      await modelsApi.patchModel(record.id, { enabled: !record.enabled });
      addToast("success", record.enabled ? "已禁用" : "已启用", `${record.displayName} 已${record.enabled ? "禁用（路由仍可寻址）" : "启用"}。`);
      onReload();
    } catch (err) {
      addToast("error", "操作失败", String(err instanceof Error ? err.message : err));
    }
  };

  /** 组级删除确认（P1-g-3）：批量删组内模型；custom 行连带 DELETE /v1/providers/{name}。 */
  const confirmDeleteGroup = async () => {
    if (!deletingGroup) return;
    setGroupBusy(true);
    const { name, builtin, models } = deletingGroup;
    let ok = 0;
    let firstErr = "";
    for (const m of models) {
      try {
        await modelsApi.deleteModel(m.id);
        ok += 1;
      } catch (err) {
        if (!firstErr) firstErr = String(err instanceof Error ? err.message : err);
      }
    }
    let rowNote = "";
    if (!builtin) {
      try {
        await modelsApi.deleteProviderRow(name);
        rowNote = "，服务商行已删除";
      } catch (err) {
        rowNote = `；服务商行删除失败：${String(err instanceof Error ? err.message : err)}`;
      }
    }
    setGroupBusy(false);
    if (firstErr) {
      addToast("warning", "部分删除", `已删除 ${ok}/${models.length} 条模型${rowNote}。首个错误：${firstErr}`);
    } else {
      addToast("success", "已删除", `已删除 ${name} 组内 ${ok} 条模型${rowNote}。`);
    }
    setDeletingGroup(null);
    onReload();
  };

  // kind chips：store 内模型 kind 去重（不写死清单），按既定顺序展示。
  const kindOptions = useMemo(() => {
    const present = new Set(catalogModels.map((m) => m.kind));
    const ordered = MODEL_KIND_ORDER.filter((k) => present.has(k));
    const rest = Array.from(present).filter((k) => !MODEL_KIND_ORDER.includes(k));
    return [...ordered, ...rest];
  }, [catalogModels]);

  const kindCounts = useMemo(() => {
    const map = new Map<ModelKind, number>();
    for (const m of catalogModels) map.set(m.kind, (map.get(m.kind) ?? 0) + 1);
    return map;
  }, [catalogModels]);

  // 过滤管线：kind chips（多选跨分区）→ 搜索（modelId / displayName / providerName 三字段）。
  const filtered = useMemo(() => {
    const byKind = filterByKinds(catalogModels, activeKinds);
    const q = searchQuery.trim().toLowerCase();
    if (!q) return byKind;
    return byKind.filter(
      (m) =>
        m.modelId.toLowerCase().includes(q) ||
        m.displayName.toLowerCase().includes(q) ||
        m.providerName.toLowerCase().includes(q),
    );
  }, [catalogModels, activeKinds, searchQuery]);

  /** 「服务商」列显示名：预设 display_name 优先；custom 占位行显示「自定义」。 */
  const providerLabelOf = (name: string): string => {
    if (name === "custom") return "自定义";
    return providerRows.find((r) => r.name === name)?.displayName ?? name;
  };

  const toggleKind = (k: ModelKind) =>
    setActiveKinds((ks) => (ks.includes(k) ? ks.filter((x) => x !== k) : [...ks, k]));

  const shareKeyModels = shareKeyGroup ? catalogModels.filter((m) => m.providerName === shareKeyGroup) : [];

  return (
    <div className="relative flex h-full w-full overflow-hidden bg-[var(--color-bg-settings)] theme-transition">
      <main className="flex-1 overflow-y-auto custom-scrollbar">
        <div className="mx-auto max-w-5xl space-y-5 px-8 py-8">
          {/* 页头 */}
          <div className="flex items-center gap-2.5">
            <Cpu size={18} className="text-[var(--color-accent)]" />
            <h3 className="text-base font-bold text-[var(--color-text-primary)]">模型引擎</h3>
          </div>

          {/* ① 核心模型设定（P2-d-1：对话/标题两行场景策略，单源 model_policy 表） */}
          <div className="surface-panel surface-border-default theme-transition">
            <div className="mb-4 flex items-center gap-2">
              <Sliders size={16} className="text-[var(--color-text-secondary)]" />
              <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">核心模型设定</h4>
            </div>
            <ModelPolicyRow policy={policy} onChanged={onReload} />
            {/* 关键联动说明（UX 评审 P2-3）：管家与记忆能力挂在对话模型之上，
                在这里说清因果，避免用户困惑「为什么管家没反应」。 */}
            <div className="mt-3 text-11 text-[var(--color-text-tertiary)]">
              设置默认模型后，管家总管与记忆功能将自动启用。
            </div>
          </div>

          {/* ② 添加按钮 + 搜索 + kind 过滤 chips（多选、跨分区） */}
          <div className="space-y-2.5">
            <div className="flex items-center gap-2.5">
              <button
                type="button"
                onClick={() => setShowAdd(true)}
                className="flex shrink-0 cursor-pointer items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-2 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
              >
                <Plus size={14} /> 添加模型
              </button>
              <div className="relative flex-1">
                <Search size={13} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]" />
                <input
                  type="text"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder="搜索模型 / 服务商..."
                  className="w-full field py-2 pl-8 pr-3 text-xs font-medium text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)] placeholder:text-[var(--color-text-tertiary)]"
                />
              </div>
            </div>
            {kindOptions.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5">
                {kindOptions.map((k) => {
                  const active = activeKinds.includes(k);
                  return (
                    <button
                      key={k}
                      type="button"
                      onClick={() => toggleKind(k)}
                      className={`flex cursor-pointer items-center gap-1 rounded-full border px-2.5 py-1 text-11 font-semibold transition-colors ${
                        active
                          ? "border-[var(--color-accent)]/50 bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                          : "border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
                      }`}
                    >
                      {modelKindLabel(k)}
                      <span className="opacity-60">{kindCounts.get(k) ?? 0}</span>
                    </button>
                  );
                })}
                {activeKinds.length > 0 && (
                  <button
                    type="button"
                    onClick={() => setActiveKinds([])}
                    className="cursor-pointer px-1.5 text-11 font-semibold text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
                  >
                    清除过滤
                  </button>
                )}
              </div>
            )}
          </div>

          {/* ③ 平铺模型表格（内置 / 自定义来源分区 + 服务商分组级行动区） */}
          <div className="surface-panel surface-border-default p-4 theme-transition">
            <ModelTable
              records={filtered}
              defaultModel={defaultModel}
              providerLabelOf={providerLabelOf}
              emptyHint={catalogModels.length === 0 ? "暂无模型，点击「添加模型」接入" : "未找到匹配的模型"}
              onOpenDetail={(r) => setDetailRecord(r)}
              onSetDefault={(r) => void setDefault(r.id)}
              onTest={(r) => void testModel(r)}
              onEdit={(r) => setEditingRecord(r)}
              onDelete={(r) => setDeleting(r)}
              onToggleEnabled={(r) => void toggleEnabled(r)}
              onUpdateGroupKey={(name) => setShareKeyGroup(name)}
              onSyncGroup={(name) => void syncGroup(name)}
              syncingGroup={syncingGroup}
              onDeleteGroup={(name, builtin) =>
                setDeletingGroup({ name, builtin, models: catalogModels.filter((m) => m.providerName === name) })
              }
            />
            {/* 本地用户空内置分区引导（F2）：内置模型由企业平台统一下发，未接入时提示去登录 */}
            {authority === "local" && !catalogModels.some((m) => m.source === "builtin") && (
              <div className="mt-3 flex items-center gap-3 rounded-lg border border-dashed border-[var(--color-border-default)] px-4 py-3 theme-transition">
                <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]">
                  <Building2 size={16} />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="text-xs font-semibold text-[var(--color-text-primary)]">企业内置模型</div>
                  <div className="mt-0.5 text-11 leading-relaxed text-[var(--color-text-tertiary)]">
                    登录企业账号后，平台内置模型将自动出现在此处，无需配置密钥即可使用。
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => void logout()}
                  className="shrink-0 cursor-pointer rounded-lg bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-white transition-opacity hover:opacity-90"
                >
                  前往企业登录
                </button>
              </div>
            )}
          </div>

          {/* ④ 底部添加入口 */}
          <button
            type="button"
            onClick={() => setShowAdd(true)}
            className="flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-xl border border-dashed border-[var(--color-border-default)] py-3 text-xs font-semibold text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <Plus size={14} /> 添加模型
          </button>
        </div>
      </main>

      {/* 详情模态窗口（点行打开，统一 Modal 壳） */}
      <ModelDetailPanel
        record={detailRecord}
        providerRow={detailRecord ? providerRows.find((r) => r.name === detailRecord.providerName) : undefined}
        onClose={() => setDetailRecord(null)}
      />

      {/* 删除模型确认（原生 confirm 在 Tauri WebView2 中被抑制） */}
      <Modal
        isOpen={!!deleting}
        onClose={() => setDeleting(null)}
        title="删除模型"
        type="warning"
        message={`确认删除模型「${deleting?.displayName ?? ""}」（${deleting?.id ?? ""}）？删除将连带清退引用它的默认策略与创作默认。`}
        confirmText="删除"
        onConfirm={() => {
          if (deleting) void removeModel(deleting);
        }}
      />

      {/* 删除服务商组确认（P1-g-3：列出组内模型；builtin 仅批量删模型，custom 连带删行） */}
      <Modal
        isOpen={!!deletingGroup}
        onClose={() => setDeletingGroup(null)}
        title={`删除服务商组「${deletingGroup ? providerLabelOf(deletingGroup.name) : ""}」`}
        type="warning"
        confirmText={deletingGroup?.builtin ? "删除组内模型" : "删除模型与服务商行"}
        isLoading={groupBusy}
        message={
          <span>
            {deletingGroup?.builtin
              ? "该组为预置服务商（预置行不可删除）：仅删除组内模型。"
              : "该组为自定义服务商：将删除组内全部模型，并连带删除服务商行。"}
            {deletingGroup && deletingGroup.models.length > 0 && (
              <span className="mt-2 block rounded-md bg-[var(--color-bg-hover)] px-2.5 py-2 text-xs leading-relaxed">
                共 <b>{deletingGroup.models.length}</b> 条模型：
                {deletingGroup.models.slice(0, 8).map((m) => m.modelId).join("、")}
                {deletingGroup.models.length > 8 ? ` 等 ${deletingGroup.models.length} 条` : ""}
              </span>
            )}
          </span>
        }
        onConfirm={() => void confirmDeleteGroup()}
      />

      {/* 添加模型弹窗（模型 | 服务商 双 Tab） */}
      <AddModelModal isOpen={showAdd} onClose={() => setShowAdd(false)} onSaved={onReload} />

      {/* 组级 Key 弹层（P1-g-4） */}
      <ShareKeyModal
        isOpen={!!shareKeyGroup}
        onClose={() => setShareKeyGroup(null)}
        providerName={shareKeyGroup ?? ""}
        providerLabel={shareKeyGroup ? providerLabelOf(shareKeyGroup) : ""}
        groupModels={shareKeyModels}
        onSaved={onReload}
      />

      {/* 编辑模型弹窗（PATCH 化：五组字段，只提交改动字段） */}
      <ModelEditModal
        isOpen={!!editingRecord}
        onClose={() => setEditingRecord(null)}
        record={editingRecord}
        onSave={(patch) => {
          if (editingRecord) void saveModelEdit(editingRecord, patch);
        }}
      />
    </div>
  );
}
