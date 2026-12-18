// 插件中心的自包含弹窗：技能表单 / SKILL.md 查看 / SkillHub 详情。
// 从 PluginCenterView 抽出（P1-2 文件规模治理）。表单状态仍由父组件持有，
// 这里只做展示与回调，避免拆分改变既有交互逻辑。
import { Modal } from "../common/Modal";
import { Markdown } from "../common/Markdown";
import type { Skill, SkillHubDetail, SkillScope, SkillSquareItem } from "../../types/skill";
import { HubDetailBody } from "./PluginCenterHubDetail";

/** 技能表单字段（新建 / 编辑共用）。 */
export interface SkillForm {
  name: string;
  description: string;
  instructions: string;
  scope: SkillScope;
}

export const EMPTY_SKILL_FORM: SkillForm = { name: "", description: "", instructions: "", scope: "project" };

/** 新建 / 编辑技能弹窗：编辑态锁定技能名与作用域。 */
export function SkillFormModal({
  isOpen,
  editing,
  form,
  busy,
  onChange,
  onSave,
  onClose,
}: {
  isOpen: boolean;
  editing: Skill | null;
  form: SkillForm;
  busy: boolean;
  onChange: (updater: (f: SkillForm) => SkillForm) => void;
  onSave: () => void;
  onClose: () => void;
}) {
  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title={editing ? "编辑技能" : "新建技能"}
      size="lg"
      type="confirm"
      confirmText={editing ? "保存" : "创建"}
      isLoading={busy}
      onConfirm={onSave}
    >
      <div className="space-y-3">
        <div>
          <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">技能名</label>
          <input
            value={form.name}
            disabled={!!editing}
            onChange={(e) => onChange((f) => ({ ...f, name: e.target.value }))}
            placeholder="skill-name"
            className="w-full field-sm px-3 py-2 text-13 disabled:opacity-50"
          />
        </div>
        <div>
          <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">描述</label>
          <input
            value={form.description}
            onChange={(e) => onChange((f) => ({ ...f, description: e.target.value }))}
            placeholder="技能用途与触发场景"
            className="w-full field-sm px-3 py-2 text-13"
          />
        </div>
        <div>
          <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">指令（SKILL.md 正文）</label>
          <textarea
            value={form.instructions}
            onChange={(e) => onChange((f) => ({ ...f, instructions: e.target.value }))}
            rows={8}
            placeholder="技能执行指令…"
            className="w-full field-sm px-3 py-2 font-mono text-13"
          />
        </div>
        {!editing && (
          <div>
            <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">作用域</label>
            <div className="flex items-center gap-2">
              {(["global", "project"] as SkillScope[]).map((sc) => (
                <button
                  key={sc}
                  onClick={() => onChange((f) => ({ ...f, scope: sc }))}
                  className={`rounded-sm border px-3 py-1.5 text-12 font-semibold transition-colors ${
                    form.scope === sc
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
  );
}

/** SKILL.md 查看弹窗。 */
export function SkillDocModal({
  target,
  onClose,
}: {
  target: { name: string; path: string; content: string } | null;
  onClose: () => void;
}) {
  return (
    <Modal isOpen={!!target} onClose={onClose} title={`SKILL.md · ${target?.name || ""}`} size="2xl" hideFooter>
      {target && (
        <>
          <div className="mb-3 font-mono text-11 text-[var(--color-text-tertiary)]">{target.path}</div>
          {target.content ? (
            <Markdown content={target.content} />
          ) : (
            <p className="text-12 text-[var(--color-text-tertiary)]">（无指令内容）</p>
          )}
        </>
      )}
    </Modal>
  );
}

/** SkillHub 技能详情弹窗（安全报告 / 统计 / 上游主页）。 */
export function HubDetailModal({
  item,
  detail,
  loading,
  installed,
  installing,
  onInstall,
  onClose,
}: {
  item: SkillSquareItem | null;
  detail: SkillHubDetail | null;
  loading: boolean;
  installed: boolean;
  installing: boolean;
  onInstall: () => void;
  onClose: () => void;
}) {
  return (
    <Modal
      isOpen={!!item}
      onClose={onClose}
      title={detail?.displayName || item?.displayName || item?.slug || "技能详情"}
      size="lg"
      hideFooter
    >
      {loading ? (
        <p className="py-6 text-center text-13 text-[var(--color-text-tertiary)]">加载详情中…</p>
      ) : detail ? (
        <HubDetailBody detail={detail} installed={installed} installing={installing} onInstall={onInstall} />
      ) : null}
    </Modal>
  );
}
