/**
 * 管家组队团队卡（阶段 B，ADR-013 D1）：管家经 team_summary_card 工具宣告的
 * 团队配置总览。展示配置概览（模式/协调/轮数/工作目录）与成员列表（按
 * `member_entry_ids` 从对话流取成员卡最新状态，含已移除标注）；pending 时
 * 提供「开始执行 / 取消」（confirm_start 失败为 HTTP 200 + ok:false，行内
 * 提示可重试），confirmed 后提供「打开团队」跳转主窗口团队视图。
 */

import { useEffect, useState } from "react";

import { butlerApi } from "../../../api/butler";
import { Tooltip } from "../../common/Tooltip";
import { apiErrorMessage } from "../../../api/client";
import { useButlerStore } from "../../../store/butlerStore";
import type {
  ButlerStreamEntry,
  ButlerTeamCardData,
  ButlerTeamMemberCardData,
} from "../../../types/butler";
import { openTeamDetail } from "../butlerActions";

const MODE_LABELS: Record<string, string> = {
  brainstorm: "头脑风暴",
  debate: "结构化辩论",
  socratic: "苏格拉底教学",
  meeting: "模拟会议",
  collaboration: "多智能体协作",
};

const COORD_LABELS: Record<string, string> = {
  flat: "平级协同",
  leader_driven: "负责人主导",
};

const ROLE_LABELS: Record<string, string> = {
  planner: "规划者",
  worker: "执行者",
  moderator: "主持人",
  participant: "参与者",
  observer: "观察者",
};

const STATUS_BADGES: Record<ButlerTeamCardData["status"], { label: string; cls: string }> = {
  pending: {
    label: "待确认",
    cls: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]",
  },
  confirmed: {
    label: "已确认",
    cls: "bg-[var(--color-success-subtle)] text-[var(--color-success)]",
  },
  cancelled: {
    label: "已取消",
    cls: "bg-[var(--color-border-subtle)] text-[var(--color-text-tertiary)]",
  },
};

const inputRowCls = "text-12 leading-relaxed text-[var(--color-text-secondary)]";

/** 工作目录两态（ADR-013 D3）：值对齐后端 `WorkdirMode`。 */
const WORKDIR_MODES = [
  {
    value: "teams_subdir",
    label: "独立团队目录",
    hint: "产物落 <工作区>/.teams/<团队>/，与项目文件隔离",
  },
  {
    value: "workspace_root",
    label: "直接工作空间",
    hint: "不建子目录，团队直接读写项目工作区（同一工作区同时只允许一个此类团队运行）",
  },
] as const;

/** 「打开团队」按钮（独立小组件：缩窄 teamId 非空，避免闭包内 non-null 断言）。 */
function OpenTeamButton({ teamId }: { teamId: string }) {
  return (
    <button
      className="rounded bg-[var(--color-accent)] px-2.5 py-1 text-12 text-white disabled:opacity-50"
      onClick={() => void openTeamDetail(teamId)}
    >
      打开团队
    </button>
  );
}

export function ButlerTeamSummaryCard({ entry }: { entry: ButlerStreamEntry }) {
  const card = entry.card?.card_type === "team" ? entry.card : null;
  // 对话流条目（成员卡编辑/移除广播同 id 原位替换，此处直接取到最新状态）。
  const conversation = useButlerStore((s) => s.conversation);
  const refreshConversation = useButlerStore((s) => s.refreshConversation);
  const [busy, setBusy] = useState<"start" | "cancel" | "workdir" | null>(null);
  const [error, setError] = useState<string | null>(null);

  // 悬浮窗挂载时可能错过成员卡广播：兜底增量对账一次（since_ts 代价小）。
  useEffect(() => {
    if (card?.status === "pending") void refreshConversation().catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  if (!card) {
    return (
      <div className="text-13 leading-relaxed break-words text-[var(--color-text-primary)]">
        {entry.content}
      </div>
    );
  }

  // 成员卡最新状态：member_entry_ids → 条目 id 映射（缺失条目跳过）。
  const entryById = new Map(conversation.map((e) => [e.id, e]));
  const members = card.member_entry_ids
    .map((id) => entryById.get(id)?.card)
    .filter((c): c is ButlerTeamMemberCardData => Boolean(c && c.card_type === "member"));
  const activeMembers = members.filter((m) => !m.removed);

  const runAction = async (action: "cancel_team") => {
    setBusy("cancel");
    setError(null);
    try {
      const res = await butlerApi.cardAction({ entry_id: entry.id, action });
      if (!res.ok) setError(res.error ?? "操作失败");
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  /** 切换工作目录两态（ADR-013 D3）：回写团队卡，确认建团时服务端按此值分流。 */
  const switchWorkdir = async (mode: string) => {
    if ((card?.workdir_mode ?? "teams_subdir") === mode) return;
    setBusy("workdir");
    setError(null);
    try {
      const res = await butlerApi.cardAction({
        entry_id: entry.id,
        action: "update_team",
        workdir_mode: mode,
      });
      if (!res.ok) setError(res.error ?? "切换工作目录失败");
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  const confirmStart = async () => {
    setBusy("start");
    setError(null);
    try {
      const res = await butlerApi.cardAction({ entry_id: entry.id, action: "confirm_start" });
      if (!res.ok) {
        // 建团失败：HTTP 200 + ok:false（卡片仍 pending，可重试）。
        setError(res.error ?? "建团失败");
      } else if (res.start_error) {
        setError(`团队已创建，但启动失败：${res.start_error}。可在团队列表中手动启动。`);
      }
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  const badge = STATUS_BADGES[card.status];

  return (
    <div className="max-w-[min(100%,560px)] rounded border border-[var(--color-border-subtle)] bg-[var(--butler-bubble-other-bg)] px-3 py-2 shadow-[var(--butler-bubble-shadow)]">
      <div className="flex items-center gap-2">
        <span className="text-13 font-medium text-[var(--color-text-primary)]">{card.name}</span>
        <span className={`rounded px-1.5 py-0.5 text-11 ${badge.cls}`}>{badge.label}</span>
      </div>
      <div className={`mt-1.5 ${inputRowCls}`}>
        主题：{card.topic}
        <br />
        形态：{MODE_LABELS[card.mode] ?? card.mode} · {COORD_LABELS[card.coord_mode ?? "flat"] ?? card.coord_mode}
        {" · "}
        {card.max_turns ? `至多 ${card.max_turns} 轮` : "至多 10 轮（缺省）"}
      </div>

      {/* 工作目录两态（ADR-013 D3）：pending 时可切换，确认后只读展示 */}
      <div className="mt-2 border-t border-[var(--color-border-subtle)] pt-2">
        <div className="text-11 text-[var(--color-text-tertiary)]">工作目录</div>
        {card.workspace_path && (
          <Tooltip
            side="top"
            variant="multiline"
            content="发卡时绑定的工作区路径（只读）"
          >
            <div className="mt-1 w-full break-all font-mono text-11 text-[var(--color-text-tertiary)]">
              {card.workspace_path}
            </div>
          </Tooltip>
        )}
        {card.status === "pending" ? (
          <div className="mt-1 space-y-1">
            {WORKDIR_MODES.map((m) => {
              const active = (card.workdir_mode ?? "teams_subdir") === m.value;
              return (
                <label
                  key={m.value}
                  className={`flex cursor-pointer items-start gap-2 rounded border px-2 py-1.5 text-12 transition-colors ${
                    active
                      ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                      : "border-[var(--color-border-default)] hover:bg-[var(--color-bg-hover)]"
                  } ${busy !== null ? "pointer-events-none opacity-60" : ""}`}
                >
                  <input
                    type="radio"
                    name={`workdir-${entry.id}`}
                    className="mt-0.5 shrink-0"
                    checked={active}
                    disabled={busy !== null}
                    onChange={() => void switchWorkdir(m.value)}
                  />
                  <span className="min-w-0">
                    <span className="font-medium text-[var(--color-text-primary)]">{m.label}</span>
                    <span className="mt-0.5 block text-11 leading-relaxed text-[var(--color-text-tertiary)]">
                      {m.hint}
                    </span>
                  </span>
                </label>
              );
            })}
          </div>
        ) : (
          <div className="mt-1 text-12 text-[var(--color-text-secondary)]">
            {card.workdir_mode === "workspace_root" ? "直接工作空间" : "独立团队目录"}
          </div>
        )}
      </div>

      <div className="mt-2 border-t border-[var(--color-border-subtle)] pt-2">
        <div className="text-11 text-[var(--color-text-tertiary)]">成员（{activeMembers.length}）</div>
        <div className="mt-1 space-y-1">
          {members.map((m, i) => (
            <div key={`${m.name}-${i}`} className="flex items-center gap-2 text-12">
              <span className={m.removed ? "line-through text-[var(--color-text-tertiary)]" : "text-[var(--color-text-primary)]"}>
                {m.name}
              </span>
              <span className="text-[var(--color-text-tertiary)]">{ROLE_LABELS[m.role] ?? m.role}</span>
              {m.removed && (
                <span className="rounded bg-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)]">
                  已移除
                </span>
              )}
            </div>
          ))}
          {members.length === 0 && (
            <div className="text-12 text-[var(--color-text-tertiary)]">（暂无成员卡）</div>
          )}
        </div>
      </div>

      {error && <div className="mt-2 text-11 text-[var(--color-danger)]">{error}</div>}

      <div className="mt-2 flex justify-end gap-2">
        {card.status === "pending" && (
          <>
            <button
              className="rounded border border-[var(--color-border-default)] px-2.5 py-1 text-12 text-[var(--color-text-secondary)] hover:bg-[var(--color-border-subtle)] disabled:opacity-50"
              disabled={busy !== null}
              onClick={() => void runAction("cancel_team")}
            >
              {busy === "cancel" ? "取消中…" : "取消"}
            </button>
            <button
              className="rounded bg-[var(--color-accent)] px-2.5 py-1 text-12 text-white disabled:opacity-50"
              disabled={busy !== null || activeMembers.length < 2}
              onClick={() => void confirmStart()}
            >
              {busy === "start" ? "创建中…" : "开始执行"}
            </button>
          </>
        )}
        {card.status === "confirmed" && card.team_id && (
          <OpenTeamButton teamId={card.team_id} />
        )}
      </div>
      {card.status === "pending" && activeMembers.length < 2 && (
        <div className="mt-1 text-right text-11 text-[var(--color-text-tertiary)]">至少需要 2 名未移除成员</div>
      )}
    </div>
  );
}
