/**
 * 管家组队成员卡（阶段 B，ADR-013 D1）：管家经 team_member_card 工具宣告的
 * 成员配置卡片。未移除时展示名称/角色/背景/模型并提供「编辑/移除」；编辑
 * 保存与移除经 `PUT /v1/butler/conversation/card` 回写（服务端广播原位更新），
 * 已移除后只读并标注。模型下拉复用模型目录（chat 类模型；空 = 跟随默认）。
 */

import { useEffect, useState } from "react";

import { butlerApi, type ButlerCardActionInput } from "../../../api/butler";
import { apiErrorMessage } from "../../../api/client";
import {
  useChatModels,
  useModelById,
  useModelCatalogStore,
} from "../../../store/modelCatalogStore";
import type { ButlerStreamEntry } from "../../../types/butler";

/** 成员角色选项（与后端 MemberRole 5 值对齐，顺序即展示顺序）。 */
const ROLES = ["planner", "worker", "moderator", "participant", "observer"] as const;

const ROLE_LABELS: Record<string, string> = {
  planner: "规划者",
  worker: "执行者",
  moderator: "主持人",
  participant: "参与者",
  observer: "观察者",
};

const inputCls =
  "w-full rounded border border-[var(--color-border-default)] bg-[var(--color-bg-input)] px-2 py-1 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)]";

export function ButlerTeamMemberCard({ entry }: { entry: ButlerStreamEntry }) {
  const card = entry.card?.card_type === "member" ? entry.card : null;
  const chatModels = useChatModels();
  const modelInfo = useModelById(card?.model ?? "");

  const [editing, setEditing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState({ name: "", role: "worker", background: "", model: "" });

  // 模型目录懒加载（悬浮窗可能未预热；失败不打断卡片展示）。
  useEffect(() => {
    void useModelCatalogStore.getState().ensured().catch(() => {});
  }, []);

  if (!card) {
    // 旧日志行 / card 缺失兜底：退化为纯文本行。
    return <div className="text-13 leading-relaxed break-words text-[var(--color-text-primary)]">{entry.content}</div>;
  }

  const startEdit = () => {
    setDraft({
      name: card.name,
      role: card.role,
      background: card.background ?? "",
      model: card.model ?? "",
    });
    setError(null);
    setEditing(true);
  };

  const runAction = async (input: ButlerCardActionInput, done?: () => void) => {
    setBusy(true);
    setError(null);
    try {
      const res = await butlerApi.cardAction(input);
      if (!res.ok) {
        setError(res.error ?? "操作失败");
        return;
      }
      done?.();
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  if (card.removed) {
    return (
      <div className="max-w-[min(100%,560px)] rounded border border-[var(--color-border-subtle)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)] opacity-70">
        <div className="flex items-center gap-2 text-12 font-medium">
          <span className="line-through">{card.name}</span>
          <span className="text-[var(--color-text-tertiary)]">{ROLE_LABELS[card.role] ?? card.role}</span>
          <span className="rounded bg-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)]">已移除</span>
        </div>
      </div>
    );
  }

  if (editing) {
    return (
      <div className="max-w-[min(100%,560px)] rounded border border-[var(--color-accent)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]">
        <div className="text-12 font-medium text-[var(--color-text-primary)]">编辑成员</div>
        <div className="mt-2 space-y-2">
          <div className="flex gap-2">
            <input
              className={inputCls}
              value={draft.name}
              placeholder="成员名称"
              onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
            />
            <select
              className={`${inputCls} w-28 shrink-0`}
              value={draft.role}
              onChange={(e) => setDraft((d) => ({ ...d, role: e.target.value }))}
            >
              {ROLES.map((r) => (
                <option key={r} value={r}>
                  {ROLE_LABELS[r]}
                </option>
              ))}
            </select>
          </div>
          <input
            className={inputCls}
            value={draft.background}
            placeholder="背景说明（一句话职责，可空）"
            onChange={(e) => setDraft((d) => ({ ...d, background: e.target.value }))}
          />
          <select
            className={inputCls}
            value={draft.model}
            onChange={(e) => setDraft((d) => ({ ...d, model: e.target.value }))}
          >
            <option value="">跟随默认模型</option>
            {chatModels.map((m) => (
              <option key={m.id} value={m.id}>
                {m.displayName}
              </option>
            ))}
          </select>
        </div>
        {error && <div className="mt-2 text-11 text-[var(--color-danger)]">{error}</div>}
        <div className="mt-2 flex justify-end gap-2">
          <button
            className="rounded border border-[var(--color-border-default)] px-2.5 py-1 text-12 text-[var(--color-text-secondary)] hover:bg-[var(--color-border-subtle)] disabled:opacity-50"
            disabled={busy}
            onClick={() => setEditing(false)}
          >
            取消
          </button>
          <button
            className="rounded bg-[var(--color-accent)] px-2.5 py-1 text-12 text-white disabled:opacity-50"
            disabled={busy || !draft.name.trim()}
            onClick={() =>
              void runAction(
                {
                  entry_id: entry.id,
                  action: "update_member",
                  name: draft.name.trim(),
                  role: draft.role,
                  background: draft.background.trim(),
                  model: draft.model.trim(),
                },
                () => setEditing(false),
              )
            }
          >
            {busy ? "保存中…" : "保存"}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="max-w-[min(100%,560px)] rounded border border-[var(--color-border-subtle)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]">
      <div className="flex items-center gap-2 text-12 font-medium text-[var(--color-text-primary)]">
        <span>{card.name}</span>
        <span className="rounded bg-[var(--color-accent)] px-1.5 py-0.5 text-11 font-normal text-white">
          {ROLE_LABELS[card.role] ?? card.role}
        </span>
      </div>
      {card.background && (
        <div className="mt-1 text-12 leading-relaxed text-[var(--color-text-secondary)]">{card.background}</div>
      )}
      <div className="mt-1 text-11 text-[var(--color-text-tertiary)]">
        模型：{card.model ? (modelInfo?.displayName ?? card.model) : "跟随默认"}
      </div>
      {error && <div className="mt-1 text-11 text-[var(--color-danger)]">{error}</div>}
      <div className="mt-2 flex justify-end gap-2">
        <button
          className="rounded border border-[var(--color-border-default)] px-2.5 py-1 text-12 text-[var(--color-text-secondary)] hover:bg-[var(--color-border-subtle)] disabled:opacity-50"
          disabled={busy}
          onClick={startEdit}
        >
          编辑
        </button>
        <button
          className="rounded border border-[var(--color-border-default)] px-2.5 py-1 text-12 text-[var(--color-danger)] hover:bg-[var(--color-border-subtle)] disabled:opacity-50"
          disabled={busy}
          onClick={() => void runAction({ entry_id: entry.id, action: "remove_member" })}
        >
          移除
        </button>
      </div>
    </div>
  );
}
