import { useState } from "react";
import { createPortal } from "react-dom";
import { Pencil, Trash2, X } from "lucide-react";
import type { AgentDetail, AgentInput } from "../../types/agent";
import { toInput } from "./agentInput";
import { AgentAvatar, avatarUrl } from "./AgentAvatar";
import { DomainCombo, type DomainOption } from "./DomainCombo";
import { SkillPicker } from "./SkillPicker";
import { AvatarPicker } from "./AvatarPicker";
import { Tooltip } from "../common/Tooltip";

const inputCls =
  "w-full field-sm px-3 py-1.5 text-13 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-quaternary)] focus:border-[var(--color-border-focus)]";

/** 详情弹窗：查看态与编辑态共用同一套 UI（单弹窗双态）。
 *  - 编辑仅非内置可用；内置显示只读提示条且隐藏编辑入口；
 *  - 前端只做数据管理：仅编辑 AgentDef 结构化字段，系统提示词由后端编译，不在此展示；
 *  - Escape 分层：技能面板/领域下拉（组件内部 stopPropagation 收起）→ 退回查看态 → 关闭弹窗。 */
export function AgentDetailModal({
  detail,
  domains,
  onClose,
  onUse,
  onSave,
  onDelete,
}: {
  detail: AgentDetail;
  domains: DomainOption[];
  onClose: () => void;
  onUse: () => void;
  /** 保存编辑：父层负责 API 调用、列表刷新与 detail 回填；失败时抛错保持编辑态。 */
  onSave: (input: AgentInput) => Promise<void>;
  onDelete: () => void;
}) {
  const isBuiltin = detail.source === "builtin";
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<AgentInput | null>(null);
  const [saving, setSaving] = useState(false);

  const startEdit = () => {
    setDraft(toInput(detail)); // 编辑快照：取消不污染原数据
    setEditing(true);
  };
  const cancelEdit = () => {
    setDraft(null);
    setEditing(false);
  };

  const save = async () => {
    if (!draft || saving) return;
    if (!draft.agent_name.trim() || !draft.agent_role.trim()) return;
    setSaving(true);
    try {
      await onSave({ ...draft, traits: draft.traits.map((t) => t.trim()).filter(Boolean) });
      setDraft(null);
      setEditing(false);
    } catch {
      // 父层已提示错误；保持编辑态便于修正
    } finally {
      setSaving(false);
    }
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[var(--z-modal-backdrop)] flex items-center justify-center bg-[var(--overlay-backdrop)] p-4"
      onClick={onClose}
    >
      <div
        className="flex max-h-[90vh] w-full max-w-xl flex-col overflow-hidden rounded-lg bg-[var(--color-bg-panel)] shadow-[var(--shadow-xl)]"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== "Escape" || saving) return;
          e.stopPropagation();
          if (editing) cancelEdit();
          else onClose();
        }}
      >
        {/* 头部：头像 + 名称（编辑态就地输入）+ 内置徽标 + 编辑入口 */}
        <div className="flex items-start gap-3 p-6 pb-4">
          <AgentAvatar
            src={avatarUrl(editing && draft ? draft.avatar : detail.avatar)}
            name={detail.agent_name}
          />
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              {editing && draft ? (
                <input
                  autoFocus
                  value={draft.agent_name}
                  onChange={(e) => setDraft({ ...draft, agent_name: e.target.value })}
                  placeholder="智能体名称"
                  className={`${inputCls} h-7 flex-1 py-0 text-15 font-semibold`}
                />
              ) : (
                <h3 className="truncate text-15 font-semibold text-[var(--color-text-primary)]">
                  {detail.agent_name}
                </h3>
              )}
              {isBuiltin && (
                <span className="shrink-0 rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]">
                  内置
                </span>
              )}
            </div>
            <p className="mt-0.5 truncate text-12 text-[var(--color-text-secondary)]">{detail.agent_role}</p>
          </div>
          {!isBuiltin && !editing && (
            <Tooltip content="编辑" side="top">
              <button
                onClick={startEdit}
                aria-label="编辑智能体"
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <Pencil size={13} />
              </button>
            </Tooltip>
          )}
          <button
            onClick={onClose}
            aria-label="关闭"
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <X size={14} />
          </button>
        </div>

        {/* 主体字段：布局固定，值区按 editing 双态渲染 */}
        <div className="flex-1 space-y-3.5 overflow-y-auto px-6 pb-4 text-13 custom-scrollbar">
          {isBuiltin && (
            <div className="flex items-center gap-2 rounded-sm bg-[var(--color-bg-input)] px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
              系统内置的智能体仅供查看与使用，不支持编辑和删除
            </div>
          )}

          {/* 编辑态新增头像行：查看态由头部展示，不重复（选择器含图片，用垂直居中而非基线行） */}
          {editing && draft && (
            <div className="flex items-center gap-x-3">
              <span className="w-[76px] shrink-0 text-12 text-[var(--color-text-tertiary)]">头像</span>
              <div className="min-w-0 flex-1">
                <AvatarPicker
                  value={draft.avatar}
                  onChange={(avatar) => setDraft({ ...draft, avatar })}
                  name={detail.agent_name}
                />
              </div>
            </div>
          )}

          <Row label="角色" required>
            {editing && draft ? (
              <input
                value={draft.agent_role}
                onChange={(e) => setDraft({ ...draft, agent_role: e.target.value })}
                placeholder="如：技术负责人"
                className={inputCls}
              />
            ) : (
              <p className="text-[var(--color-text-secondary)]">{detail.agent_role}</p>
            )}
          </Row>

          <Row label="背景">
            {editing && draft ? (
              <textarea
                value={draft.agent_background}
                onChange={(e) => setDraft({ ...draft, agent_background: e.target.value })}
                rows={3}
                placeholder="描述该智能体的专长与经验"
                className={`${inputCls} resize-y`}
              />
            ) : (
              <p className="whitespace-pre-wrap text-[var(--color-text-secondary)]">
                {detail.agent_background}
              </p>
            )}
          </Row>

          <Row label="领域">
            {editing && draft ? (
              <DomainCombo
                value={draft.domain ?? null}
                options={domains}
                onChange={(domain) => setDraft({ ...draft, domain })}
              />
            ) : detail.domain ? (
              <span className="inline-block rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]">
                {detail.domain}
              </span>
            ) : (
              <span className="text-12 text-[var(--color-text-quaternary)]">未设置</span>
            )}
          </Row>

          <Row label="特质">
            {editing && draft ? (
              <input
                value={draft.traits.join("，")}
                onChange={(e) =>
                  setDraft({ ...draft, traits: e.target.value.split(/[,，]/).map((t) => t.trim()) })
                }
                placeholder="如：严谨，细致"
                className={inputCls}
              />
            ) : detail.traits.length ? (
              <div className="flex flex-wrap gap-1">
                {detail.traits.map((t) => (
                  <span
                    key={t}
                    className="rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]"
                  >
                    {t}
                  </span>
                ))}
              </div>
            ) : (
              <span className="text-12 text-[var(--color-text-quaternary)]">未设置</span>
            )}
          </Row>

          <Row label="技能">
            {editing && draft ? (
              <SkillPicker
                selected={draft.skills}
                onChange={(skills) => setDraft({ ...draft, skills })}
              />
            ) : detail.skills.length ? (
              <div className="flex flex-wrap gap-1">
                {detail.skills.map((s) => (
                  <span
                    key={s}
                    className="rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 font-mono text-11 text-[var(--color-text-tertiary)]"
                  >
                    {s}
                  </span>
                ))}
              </div>
            ) : (
              <span className="text-12 text-[var(--color-text-quaternary)]">
                未选择 · 默认与主智能体一致
              </span>
            )}
          </Row>

          <Row label="何时使用">
            {editing && draft ? (
              <textarea
                value={draft.when_to_use ?? ""}
                onChange={(e) => setDraft({ ...draft, when_to_use: e.target.value || null })}
                rows={2}
                placeholder="描述什么场景下应使用该智能体（供广场专家委托决策参考）"
                className={`${inputCls} resize-y`}
              />
            ) : detail.when_to_use ? (
              <p className="whitespace-pre-wrap text-[var(--color-text-secondary)]">
                {detail.when_to_use}
              </p>
            ) : (
              <span className="text-12 text-[var(--color-text-quaternary)]">未设置</span>
            )}
          </Row>
        </div>

        {/* 底部：查看态（删除/使用）/ 编辑态（取消/保存） */}
        {editing ? (
          <div className="flex items-center gap-2 border-t border-[var(--color-border-subtle)] px-6 py-4">
            <span className="flex-1" />
            <button onClick={cancelEdit} className="btn btn-secondary">
              取消
            </button>
            <button
              onClick={() => void save()}
              disabled={saving || !draft?.agent_name.trim() || !draft?.agent_role.trim()}
              className="btn btn-primary disabled:opacity-50"
            >
              {saving ? "保存中…" : "保存"}
            </button>
          </div>
        ) : (
          <div className="flex items-center gap-2 border-t border-[var(--color-border-subtle)] px-6 py-4">
            {!isBuiltin && (
              <button onClick={onDelete} className="btn btn-danger">
                <Trash2 size={13} />
                删除
              </button>
            )}
            <span className="flex-1" />
            <button onClick={onUse} className="btn btn-primary">
              使用
            </button>
          </div>
        )}
      </div>
    </div>,
    document.body,
  );
}

/** 双态字段行：固定 label 列 + 值区（值区内容由调用方按 editing 条件渲染）。 */
function Row({
  label,
  required,
  children,
}: {
  label: string;
  required?: boolean;
  children: React.ReactNode;
}) {
  return (
    <div className="grid grid-cols-[76px_minmax(0,1fr)] items-baseline gap-x-3">
      <span className="text-12 text-[var(--color-text-tertiary)]">
        {label}
        {required && <span className="text-[var(--color-error)]"> *</span>}
      </span>
      <div className="min-w-0">{children}</div>
    </div>
  );
}
