/**
 * 管家「给团队派活」面板（W2，ADR-013 阶段 A 派活入口）。
 *
 * 场景：用户不离开悬浮窗，把一句话任务投给已有智能体团队。团队列表取
 * `/v1/agent-teams` 摘要（后端按创建时间降序），缺省选中最近创建的一支；
 * 投递走 `intervene` 通道——运行中即即时干预，停止态由后端按「任务消息自动
 * 启动」语义拉起团队，因此这里不调 `start`。派活成功后 `dispatchToTeam`
 * 负责跳主窗口团队详情并在管家会话留痕。
 */

import { useEffect, useMemo, useState } from "react";

import { Modal } from "../common/Modal";
import { agentTeamsApi } from "../../api/agentTeams";
import { apiErrorMessage } from "../../api/client";
import type { AgentTeam } from "../../types/agentTeam";
import { teamStatusMeta } from "../../utils/teamStatus";
import { dispatchToTeam } from "./butlerActions";

interface ButlerDispatchSheetProps {
  isOpen: boolean;
  onClose: () => void;
}

/** 任务文本上限（与后端 intervene 文本量级对齐，避免一次投递过大）。 */
const TASK_MAX = 2000;

export function ButlerDispatchSheet({ isOpen, onClose }: ButlerDispatchSheetProps) {
  const [teams, setTeams] = useState<AgentTeam[]>([]);
  const [teamId, setTeamId] = useState("");
  const [task, setTask] = useState("");
  const [loading, setLoading] = useState(false);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // 每次打开重新拉团队列表（团队可能在两次打开之间新建/删除）。
  useEffect(() => {
    if (!isOpen) return;
    let cancelled = false;
    setTask("");
    setError(null);
    setLoading(true);
    agentTeamsApi
      .list(0, 100)
      .then(({ teams: list }) => {
        if (cancelled) return;
        setTeams(list);
        // 保留上次选择（若仍存在），否则缺省选最近创建的一支。
        setTeamId((prev) =>
          prev && list.some((t) => t.id === prev) ? prev : (list[0]?.id ?? ""),
        );
      })
      .catch((err) => {
        if (cancelled) return;
        setError(apiErrorMessage(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [isOpen]);

  const selected = useMemo(() => teams.find((t) => t.id === teamId) ?? null, [teams, teamId]);
  const canSubmit = Boolean(teamId) && task.trim().length > 0 && !sending;

  const submit = async () => {
    if (!canSubmit) return;
    setSending(true);
    setError(null);
    const ok = await dispatchToTeam(teamId, task);
    setSending(false);
    if (ok) onClose();
  };

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title="给团队派活"
      type="prompt"
      size="md"
      confirmText="派活"
      isLoading={sending}
      onConfirm={submit}
    >
      {loading ? (
        <p className="text-13 text-[var(--color-text-tertiary)]">正在读取团队…</p>
      ) : teams.length === 0 ? (
        <p className="text-13 leading-relaxed text-[var(--color-text-tertiary)]">
          还没有团队。请先在团队页创建一支团队，再回来派活。
        </p>
      ) : (
        <div className="flex flex-col gap-3">
          <label className="flex flex-col gap-1.5">
            <span className="text-12 font-medium text-[var(--color-text-secondary)]">选择团队</span>
            <select
              value={teamId}
              onChange={(e) => setTeamId(e.target.value)}
              className="field-sm w-full px-2.5 py-1.5 text-13 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
            >
              {teams.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name} · {teamStatusMeta(t.status).label}
                  {typeof t.member_count === "number" ? ` · ${t.member_count} 名成员` : ""}
                </option>
              ))}
            </select>
          </label>

          {selected && (
            <p className="flex items-start gap-1.5 text-11 leading-relaxed text-[var(--color-text-tertiary)]">
              <span
                className="mt-1 h-1.5 w-1.5 shrink-0 rounded-full"
                style={{ background: teamStatusMeta(selected.status).color }}
              />
              <span className="min-w-0 break-words">主题：{selected.topic || "（未填写）"}</span>
            </p>
          )}

          <label className="flex flex-col gap-1.5">
            <span className="text-12 font-medium text-[var(--color-text-secondary)]">任务内容</span>
            <textarea
              value={task}
              onChange={(e) => setTask(e.target.value)}
              rows={4}
              maxLength={TASK_MAX}
              placeholder="例如：核对这三个登录异常场景，定位根因并给出修复方案。"
              className="field-sm w-full resize-none px-2.5 py-1.5 text-13 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-quaternary)] focus:border-[var(--color-border-focus)]"
            />
          </label>

          <p className="text-11 leading-relaxed text-[var(--color-text-quaternary)]">
            {selected?.status === "running"
              ? "该团队正在运行：任务作为即时干预投递，会在当前轮次结束后生效。"
              : "该团队当前未运行：派活后会自动启动一轮执行。"}
          </p>

          {error && <p className="text-12 text-[var(--color-error)]">{error}</p>}
        </div>
      )}
    </Modal>
  );
}
