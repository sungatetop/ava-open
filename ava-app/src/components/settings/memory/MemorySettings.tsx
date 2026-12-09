// 记忆管理设置页：项目级（当前工作区）/ 系统级（跨工作区共享）双范围，
// 四型筛选 + 查看/编辑/新建/删除。对接 /v1/memory*（scope 参数选择记忆库）。

import { useCallback, useEffect, useMemo, useState } from "react";
import { Brain, Globe, HardDrive, Loader2, Pencil, Plus, Trash2 } from "lucide-react";
import { memoryApi } from "../../../api/memory";
import type {
  MemoryHeaderDto,
  MemoryScope,
  MemoryStatusDto,
  MemoryType,
} from "../../../api/memory";
import { useToastStore } from "../../../store/toastStore";
import { useAppViewStore } from "../../../store/appViewStore";
import { toneClass, type IconTone } from "../../../constants/iconTones";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";

/** 四型封闭分类的展示元数据（label / tone，与原型四色一致）。 */
const TYPE_META: Record<MemoryType, { label: string; tone: IconTone }> = {
  user: { label: "用户画像", tone: "violet" },
  feedback: { label: "反馈偏好", tone: "amber" },
  project: { label: "项目事实", tone: "blue" },
  reference: { label: "参考资料", tone: "cyan" },
};

const TYPE_ORDER: MemoryType[] = ["user", "feedback", "project", "reference"];

/** 四型图例说明（色点 → 类型含义，色盲用户与首次使用者可读）。 */
const TYPE_LEGEND: Record<MemoryType, string> = {
  user: "用户是谁：身份、角色与长期偏好",
  feedback: "如何协作：对回复风格与行为的反馈",
  project: "项目硬事实：结构、决策与约定",
  reference: "外部资料：链接、文档与引用出处",
};

/** 会话注入预算（对齐后端 MEMORY_INJECTION_MAX_ENTRIES，仅作容量提示展示）。 */
const INJECTION_MAX_ENTRIES = 30;

/** 记忆提取状态 → 展示元数据（UX 评审 P1-4：状态卡上浮流水可观测性）。 */
const EXTRACT_STATUS_META: Record<
  MemoryStatusDto["state"],
  { label: string; dot: string }
> = {
  idle: { label: "记忆提取：待运行", dot: "bg-[var(--color-text-quaternary)]" },
  running: { label: "记忆提取：进行中", dot: "bg-[var(--color-accent)]" },
  ok: { label: "记忆提取：正常", dot: "bg-[var(--color-success)]" },
  failed: { label: "记忆提取：失败", dot: "bg-[var(--color-error)]" },
  no_model: { label: "记忆提取：未启用（未配置对话模型）", dot: "bg-[var(--color-warning)]" },
};

/** scope 页签元数据。 */
const SCOPE_TABS: { scope: MemoryScope; label: string; description: string; icon: typeof Globe }[] = [
  {
    scope: "project",
    label: "项目级记忆",
    description: "当前工作区 · 随工作区隔离",
    icon: HardDrive,
  },
  {
    scope: "system",
    label: "系统级记忆",
    description: "跨工作区共享 · 跟随用户",
    icon: Globe,
  },
];

/** 编辑表单状态（type/name 在编辑态只读）。 */
interface FormState {
  filename: string | null; // null = 新建
  name: string;
  type: MemoryType;
  description: string;
  body: string;
}

/** filename → 展示标题（去扩展名 + 首字母大写兜底）。 */
function titleOf(header: MemoryHeaderDto): string {
  const base = header.filename.replace(/\.md$/i, "").replace(/[-_]/g, " ").trim();
  return base.charAt(0).toUpperCase() + base.slice(1);
}

export function MemorySettings() {
  const { addToast } = useToastStore();
  const [scope, setScope] = useState<MemoryScope>("project");
  const [items, setItems] = useState<MemoryHeaderDto[]>([]);
  const [typeFilter, setTypeFilter] = useState<MemoryType | null>(null);
  const [loading, setLoading] = useState(true);
  // 记忆提取流水最近一次状态（UX 评审 P1-4；加载失败静默保持 null）。
  const [extractStatus, setExtractStatus] = useState<MemoryStatusDto | null>(null);

  // 弹窗状态：编辑/新建表单与删除确认。
  const [form, setForm] = useState<FormState | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState<MemoryHeaderDto | null>(null);

  const load = useCallback(
    async (target: MemoryScope) => {
      setLoading(true);
      try {
        const res = await memoryApi.list(target);
        setItems(res.memories ?? []);
      } catch (err) {
        addToast("error", "加载失败", String(err));
      } finally {
        setLoading(false);
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );

  useEffect(() => {
    load(scope);
  }, [scope, load]);

  // 提取状态卡（UX 评审 P1-4）：进页拉取一次；失败仅调试日志（辅助信息不阻断页面）。
  useEffect(() => {
    let cancelled = false;
    memoryApi
      .status()
      .then((s) => {
        if (!cancelled) setExtractStatus(s);
      })
      .catch((err) => console.debug("[memory] 状态拉取失败:", err));
    return () => {
      cancelled = true;
    };
  }, []);

  const filtered = useMemo(
    () => (typeFilter ? items.filter((m) => m.memory_type === typeFilter) : items),
    [items, typeFilter],
  );

  const openCreate = () => {
    setForm({ filename: null, name: "", type: "project", description: "", body: "" });
  };

  const openEdit = async (header: MemoryHeaderDto) => {
    try {
      const file = await memoryApi.read(header.filename, scope);
      setForm({
        filename: file.filename,
        name: file.name || titleOf(header),
        type: file.memory_type ?? "project",
        description: file.description,
        body: file.body,
      });
    } catch (err) {
      addToast("error", "读取失败", String(err));
    }
  };

  const saveForm = async () => {
    if (!form) return;
    const name = form.name.trim();
    if (!name) {
      addToast("error", "保存失败", "请填写记忆标题。");
      return;
    }
    setSaving(true);
    try {
      if (form.filename) {
        await memoryApi.update(form.filename, scope, {
          description: form.description.trim(),
          body: form.body,
        });
      } else {
        await memoryApi.save({
          name,
          type: form.type,
          description: form.description.trim(),
          body: form.body,
          scope,
        });
      }
      addToast("success", "已保存", form.filename ? "记忆已更新。" : "记忆已创建。");
      setForm(null);
      await load(scope);
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  const doDelete = async () => {
    if (!deleting) return;
    try {
      await memoryApi.remove(deleting.filename, scope);
      addToast("success", "已删除", `记忆「${titleOf(deleting)}」已删除。`);
      setDeleting(null);
      await load(scope);
    } catch (err) {
      addToast("error", "删除失败", String(err));
    }
  };

  const activeMeta = SCOPE_TABS.find((t) => t.scope === scope)!;

  return (
    <div className="flex h-full flex-col">
      {/* 头部 */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--tone-violet-subtle)] text-[var(--tone-violet)]">
            <Brain size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">记忆管理</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              跨会话持久记忆的查看与维护；会话注入按索引行有界召回
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-4">
          {/* 提取状态卡（UX 评审 P1-4）：流水状态可观测；no_model 时给出
              「前往设置」直达模型页的因果引导。 */}
          {extractStatus ? (
            <div className="surface-panel surface-border-default flex items-center gap-3 px-4 py-3">
              <span
                className={`size-2 shrink-0 rounded-full ${EXTRACT_STATUS_META[extractStatus.state]?.dot ?? "bg-[var(--color-text-quaternary)]"}`}
              />
              <div className="min-w-0 flex-1">
                <div className="text-xs font-semibold text-[var(--color-text-primary)]">
                  {EXTRACT_STATUS_META[extractStatus.state]?.label ?? `记忆提取：${extractStatus.state}`}
                </div>
                {extractStatus.detail ? (
                  <div className="mt-0.5 break-words text-11 text-[var(--color-text-tertiary)]">
                    {extractStatus.detail}
                  </div>
                ) : null}
              </div>
              {extractStatus.state === "no_model" ? (
                <button
                  type="button"
                  onClick={() => useAppViewStore.getState().openSettingsTab("model")}
                  className="shrink-0 cursor-pointer rounded-md border border-[var(--color-border-default)] px-2 py-1 text-11 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
                >
                  前往设置
                </button>
              ) : null}
            </div>
          ) : null}

          {/* scope 双页签 */}
          <div className="grid grid-cols-2 gap-2">
            {SCOPE_TABS.map((tab) => {
              const Icon = tab.icon;
              const active = scope === tab.scope;
              return (
                <button
                  key={tab.scope}
                  onClick={() => setScope(tab.scope)}
                  className={`flex items-center gap-2.5 rounded-md border px-3 py-2.5 text-left text-sm transition-colors ${
                    active
                      ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                      : "border-[var(--color-border-default)] text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  <Icon size={15} className="shrink-0" />
                  <span className="min-w-0">
                    <span className="block font-semibold">{tab.label}</span>
                    <span className="block text-xs font-normal text-[var(--color-text-tertiary)]">
                      {tab.description}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>

          {/* 工具行：四型筛选 chips + 容量提示 + 新建 */}
          <div className="flex flex-wrap items-center gap-2">
            <button
              onClick={() => setTypeFilter(null)}
              aria-pressed={typeFilter === null}
              className={`rounded-full px-3 py-1 text-xs font-semibold transition-colors ${
                typeFilter === null
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              全部
            </button>
            {TYPE_ORDER.map((t) => {
              const meta = TYPE_META[t];
              const active = typeFilter === t;
              return (
                <button
                  key={t}
                  onClick={() => setTypeFilter(active ? null : t)}
                  aria-pressed={active}
                  className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs font-semibold transition-colors ${
                    active ? toneClass(meta.tone).chip : "bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  <span aria-hidden className={`h-1.5 w-1.5 rounded-full ${active ? "bg-current" : toneClass(meta.tone).dot}`} />
                  {meta.label}
                </button>
              );
            })}
            <span className="ml-auto text-xs text-[var(--color-text-tertiary)]">
              {activeMeta.label} · {items.length}/{INJECTION_MAX_ENTRIES} 条注入上限
            </span>
            <button
              onClick={openCreate}
              className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <Plus size={13} />
              新建记忆
            </button>
          </div>

          {/* 类型图例：色点 → 类型含义（色盲/首次使用者可读，不再只靠颜色传达类型） */}
          <div className="flex flex-wrap gap-x-5 gap-y-1 text-xs text-[var(--color-text-tertiary)]">
            {TYPE_ORDER.map((t) => {
              const meta = TYPE_META[t];
              return (
                <span key={t} className="inline-flex items-center gap-1.5">
                  <span aria-hidden className={`h-1.5 w-1.5 shrink-0 rounded-full ${toneClass(meta.tone).dot}`} />
                  <span>
                    <span className="font-semibold text-[var(--color-text-secondary)]">{meta.label}</span>
                    {" · "}
                    {TYPE_LEGEND[t]}
                  </span>
                </span>
              );
            })}
          </div>

          {/* 列表：切换作用域时保留旧列表并降低不透明度（UX 报告 P2-2 —— 此前
              整块替换为「加载中」造成一帧空白），仅首次加载无数据时展示 loading 面板。 */}
          {loading && items.length === 0 ? (
            <div className="surface-panel surface-border-default p-8 text-center text-sm text-[var(--color-text-tertiary)]">
              <Loader2 size={16} className="mx-auto mb-2 animate-spin" />
              加载中…
            </div>
          ) : filtered.length === 0 ? (
            <div className="surface-panel surface-border-default p-8 text-center">
              <Brain size={24} className="mx-auto mb-2 text-[var(--color-text-tertiary)]" />
              <p className="text-sm text-[var(--color-text-secondary)]">
                {typeFilter ? "该类型暂无记忆" : `${activeMeta.label}暂无记忆`}
              </p>
              <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
                {scope === "system"
                  ? "系统级记忆跨工作区共享，适合存放用户偏好等通用信息"
                  : "记忆随当前工作区隔离，会话中的沉淀会出现在这里"}
              </p>
            </div>
          ) : (
            <ul
              aria-busy={loading}
              className={`space-y-2 transition-opacity ${loading ? "pointer-events-none opacity-50" : ""}`}
            >
              {filtered.map((m) => {
                const meta = TYPE_META[(m.memory_type ?? "project") as MemoryType];
                return (
                  <li
                    key={m.filename}
                    className="group flex cursor-pointer items-start gap-3 surface-panel surface-border-default p-4 transition-colors hover:bg-[var(--color-bg-hover)]"
                    onClick={() => openEdit(m)}
                  >
                    <span
                      className={`mt-0.5 inline-flex shrink-0 items-center rounded-full px-2 py-0.5 text-11 font-semibold ${toneClass(meta.tone).chip}`}
                    >
                      {meta.label}
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-semibold text-[var(--color-text-primary)]">
                        {titleOf(m)}
                      </div>
                      <div className="mt-0.5 line-clamp-2 text-xs text-[var(--color-text-tertiary)]">
                        {m.description || "（无描述）"}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100">
                      <Tooltip content="编辑" side="top">
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            openEdit(m);
                          }}
                          aria-label="编辑"
                          className="rounded p-1.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)]"
                        >
                          <Pencil size={14} />
                        </button>
                      </Tooltip>
                      <Tooltip content="删除" side="top">
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            setDeleting(m);
                          }}
                          aria-label="删除"
                          className="rounded p-1.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-active)] hover:text-[var(--color-error)]"
                        >
                          <Trash2 size={14} />
                        </button>
                      </Tooltip>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>

      {/* 新建 / 编辑弹窗（编辑态 type 只读） */}
      <Modal
        isOpen={form !== null}
        onClose={() => setForm(null)}
        title={form?.filename ? "编辑记忆" : "新建记忆"}
        type="prompt"
        hideFooter
      >
        {form && (
          <div className="space-y-3">
            <div>
              <label className="mb-1 block text-xs font-semibold text-[var(--color-text-secondary)]">标题</label>
              <input
                value={form.name}
                disabled={Boolean(form.filename)}
                onChange={(e) => setForm({ ...form, name: e.target.value })}
                placeholder="如：用户技术偏好"
                className="w-full field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] disabled:opacity-60"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-[var(--color-text-secondary)]">类型</label>
              {form.filename ? (
                <div className="flex items-center gap-2">
                  <span
                    className={`inline-flex items-center rounded-full px-2 py-0.5 text-11 font-semibold ${toneClass(TYPE_META[form.type].tone).chip}`}
                  >
                    {TYPE_META[form.type].label}
                  </span>
                  <span className="text-xs text-[var(--color-text-tertiary)]">类型在创建后固定</span>
                </div>
              ) : (
                <div className="grid grid-cols-4 gap-1.5">
                  {TYPE_ORDER.map((t) => {
                    const meta = TYPE_META[t];
                    const active = form.type === t;
                    return (
                      <button
                        key={t}
                        onClick={() => setForm({ ...form, type: t })}
                        className={`rounded-md border px-2 py-1.5 text-xs font-semibold transition-colors ${
                          active
                            ? `${toneClass(meta.tone).border} ${toneClass(meta.tone).chip}`
                            : "border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
                        }`}
                      >
                        {meta.label}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-[var(--color-text-secondary)]">一句话摘要</label>
              <input
                value={form.description}
                onChange={(e) => setForm({ ...form, description: e.target.value })}
                placeholder="索引行与召回判断的关键词"
                className="w-full field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-[var(--color-text-secondary)]">内容</label>
              <textarea
                value={form.body}
                onChange={(e) => setForm({ ...form, body: e.target.value })}
                rows={6}
                placeholder="记忆正文（Markdown）"
                className="w-full resize-y field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
              />
            </div>
            <div className="flex justify-end gap-2 pt-1">
              <button
                onClick={() => setForm(null)}
                className="rounded-md border border-[var(--color-border-default)] px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
              >
                取消
              </button>
              <button
                onClick={saveForm}
                disabled={saving}
                className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
              >
                {saving && <Loader2 size={13} className="animate-spin" />}
                保存
              </button>
            </div>
          </div>
        )}
      </Modal>

      {/* 删除确认 */}
      <Modal
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        title="删除记忆"
        type="warning"
        confirmText="删除"
        isLoading={false}
        onConfirm={doDelete}
        message={
          deleting ? `确定删除记忆「${titleOf(deleting)}」？删除后不可恢复。` : ""
        }
      />
    </div>
  );
}
