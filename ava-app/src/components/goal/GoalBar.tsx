import { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  CheckCheck,
  Info,
  Pause,
  Pencil,
  Play,
  Plus,
  Target,
  Trash2,
  X,
} from "lucide-react";
import { useGoalStore } from "../../store/goalStore";
import { GOAL_PHASE_LABELS, type GoalCommand } from "../../types/goal";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";

/** 图标按钮统一样式（对齐 dsh GoalBar：纯图标 + Tooltip + aria-label）。 */
const iconBtn =
  "flex h-6 w-6 items-center justify-center rounded text-[var(--color-text-secondary)] " +
  "hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] " +
  "disabled:pointer-events-none disabled:opacity-50";

const iconBtnDanger = `${iconBtn} hover:text-[var(--color-danger)]`;

interface GoalBarProps {
  /** 空态入口回调：把 `/goal ` 预填进输入框（目标能力的可发现性入口，走查 C-1）。 */
  onRequestGoal?: () => void;
}

/**
 * 对话输入区上方的常驻目标条（GoalBar，对齐 dsh ui-goal）：
 * 主条只承载「相位标签 + 目标 + 动作图标」，轮次上限/阻塞原因收进详情浮层；
 * loading / 无目标 / complete 不渲染主条（完成即消失，v:2 无计账字段）。
 *
 * 无目标时改渲染一条细字条入口（C-1）：否则「长期目标」能力完全隐形，
 * 新用户只能靠 omnibox 探索 `/goal` 才能发现。
 *
 * 每个非终态都有操作出口（v:2 四相位）：active → 暂停/完成，
 * paused / blocked → 恢复/完成；没有 disarmed / max_turns（v:1 计账模型已拆除）。
 */
export function GoalBar({ onRequestGoal }: GoalBarProps) {
  const goal = useGoalStore((s) => s.goal);
  const sessionId = useGoalStore((s) => s.sessionId);
  const load = useGoalStore((s) => s.load);
  const editGoal = useGoalStore((s) => s.editGoal);
  const transition = useGoalStore((s) => s.transition);
  const clear = useGoalStore((s) => s.clear);
  const loading = useGoalStore((s) => s.loading);

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [pending, setPending] = useState(false);
  const pendingRef = useRef(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [detailOpen, setDetailOpen] = useState(false);
  const detailRef = useRef<HTMLDivElement | null>(null);

  // 挂载时拉取一次目标状态；此后经 goal_updated 事件实时刷新。
  useEffect(() => {
    void load(sessionId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load]);

  // 目标内容/相位变化时重置本地编辑与错误态（防止残留草稿覆写新目标）。
  useEffect(() => {
    setEditing(false);
    setActionError(null);
  }, [goal?.objective, goal?.phase]);

  // 详情浮层点击外部关闭（PopoverPanel 仅做视觉包裹，关闭逻辑由调用方持有）。
  useEffect(() => {
    if (!detailOpen) return;
    const onDown = (e: MouseEvent) => {
      if (detailRef.current && !detailRef.current.contains(e.target as Node)) {
        setDetailOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [detailOpen]);

  /** CAS 式动作包装：同帧连击直接丢弃；失败捕获为内联错误（对齐 dsh runAction）。 */
  const runAction = useCallback(async (action: () => Promise<void>): Promise<boolean> => {
    if (pendingRef.current) return false;
    pendingRef.current = true;
    setPending(true);
    setActionError(null);
    try {
      await action();
      return true;
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      pendingRef.current = false;
      setPending(false);
    }
  }, []);

  // 空态入口（C-1）：未设目标 / 目标已完成时，渲染一条细字条让「设定长期目标」
  // 可被发现；点击把 `/goal ` 预填进输入框（后续文本由用户补齐后照常发送）。
  // 加载中不渲染空态入口，避免切会话时闪一下；已有目标时不受 loading 影响。
  if (!goal || goal.phase === "complete") {
    if (!onRequestGoal || loading) return null;
    return (
      <div className="px-5 lg:px-8">
        <div className="mx-auto mb-1 max-w-[800px]">
          <button
            type="button"
            onClick={onRequestGoal}
            className="flex w-full items-center gap-1.5 rounded-lg px-2.5 py-1 text-11 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)] focus-visible:bg-[var(--color-bg-hover)] focus-visible:text-[var(--color-text-secondary)] focus-visible:outline-none"
          >
            <Plus size={12} className="shrink-0" aria-hidden />
            <span>设定本次工作目标</span>
          </button>
        </div>
      </div>
    );
  }

  const commitEdit = async () => {
    const next = draft.trim();
    if (!next) return;
    const ok = await runAction(() => editGoal(next, sessionId));
    if (ok) setEditing(false);
  };

  // 编辑态：整条替换为编辑条（对齐 dsh editBar）。
  if (editing) {
    return (
      <div className="px-5 lg:px-8">
        <div className="mx-auto mb-1 flex max-w-[800px] items-center gap-1.5 rounded-lg bg-[var(--color-bg-panel)] px-2.5 py-1.5 shadow-sm">
          <Target size={14} className="shrink-0 text-[var(--color-accent)]" aria-hidden />
          <input
            autoFocus
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void commitEdit();
              if (e.key === "Escape") setEditing(false);
            }}
            className="min-w-0 flex-1 field-xs px-1.5 py-0.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
            placeholder="编辑目标…"
            aria-label="编辑目标"
          />
          {actionError && (
            <span role="alert" className="shrink-0 max-w-[200px] truncate text-11 text-[var(--color-danger)]">
              {actionError}
            </span>
          )}
          <Tooltip content="保存" side="top">
            <button
              type="button"
              onClick={() => void commitEdit()}
              disabled={pending || draft.trim() === ""}
              className={iconBtn}
              aria-label="保存目标"
            >
              <CheckCheck size={13} />
            </button>
          </Tooltip>
          <Tooltip content="取消" side="top">
            <button
              type="button"
              onClick={() => setEditing(false)}
              disabled={pending}
              className={iconBtn}
              aria-label="取消编辑"
            >
              <X size={13} />
            </button>
          </Tooltip>
        </div>
      </div>
    );
  }

  // 相位 → 操作出口（v:2 迁移白名单：active→pause/complete，
  // paused/blocked→resume/complete；complete 已在上方返回 null）。
  const statusActions: { cmd: GoalCommand; label: string; Icon: typeof Pause }[] =
    goal.phase === "active"
      ? [
          { cmd: "pause", label: "暂停", Icon: Pause },
          { cmd: "complete", label: "完成", Icon: Check },
        ]
      : [
          { cmd: "resume", label: "恢复", Icon: Play },
          { cmd: "complete", label: "完成", Icon: Check },
        ];

  const blockedMessage = goal.blocked_reason?.message ?? "";

  // 外层容器与对话输入区对齐；主条只留 标签 + 目标 + 动作（信息分层对齐 dsh）。
  return (
    <div className="px-5 lg:px-8">
      <div className="relative mx-auto mb-1 max-w-[800px]" ref={detailRef}>
        {/* 详情浮层：相位 / 轮次上限 / 阻塞原因（向上弹出）。 */}
        <PopoverPanel
          open={detailOpen}
          dir="up"
          className="absolute bottom-full right-0 z-20 mb-1.5 w-[320px] rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3 shadow-lg"
        >
          <div className="grid grid-cols-2 gap-x-4 gap-y-1.5 text-11 text-[var(--color-text-secondary)]">
            <span>相位</span>
            <span className="text-right text-[var(--color-text-primary)]">
              {GOAL_PHASE_LABELS[goal.phase]}
            </span>
            <span>轮次上限</span>
            <span className="text-right text-[var(--color-text-primary)]">
              {goal.max_goal_rounds}
            </span>
            <span>修订</span>
            <span className="text-right text-[var(--color-text-primary)]">r{goal.revision}</span>
          </div>
          {goal.phase === "blocked" && blockedMessage && (
            <p className="mt-2 border-t border-[var(--color-border-subtle)] pt-2 text-11 text-[var(--color-text-secondary)]">
              <span className="text-[var(--color-text-primary)]">阻塞原因：</span>
              {blockedMessage}
            </p>
          )}
        </PopoverPanel>

        {/* 主条：相位标签 + 目标 + 动作图标。 */}
        <div className="flex items-center gap-2 rounded-lg bg-[var(--color-bg-panel)] px-2.5 py-1.5 shadow-sm">
          <Target size={14} className="shrink-0 text-[var(--color-accent)]" aria-hidden />
          <Tooltip
            content={blockedMessage}
            variant="multiline"
            disabled={goal.phase !== "blocked" || !blockedMessage}
            side="top"
            wrapperClassName="inline-flex shrink-0"
          >
            <span
              className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1 py-0.5 text-11 text-[var(--color-accent)]"
            >
              {GOAL_PHASE_LABELS[goal.phase]}
            </span>
          </Tooltip>
          <Tooltip content={goal.objective} variant="multiline" side="top" wrapperClassName="block min-w-0 flex-1">
            <span className="block truncate text-12 text-[var(--color-text-primary)]">
              {goal.objective}
            </span>
          </Tooltip>
          {actionError && (
            <Tooltip content={actionError} variant="multiline" side="top" wrapperClassName="inline-flex shrink-0">
              <span
                role="alert"
                className="max-w-[200px] truncate text-11 text-[var(--color-danger)]"
              >
                {actionError}
              </span>
            </Tooltip>
          )}
          <div className="flex shrink-0 items-center gap-0.5">
            {statusActions.map(({ cmd, label, Icon }) => (
              <Tooltip key={cmd} content={label} side="top">
                <button
                  type="button"
                  onClick={() => void runAction(() => transition(cmd, sessionId))}
                  disabled={pending}
                  className={iconBtn}
                  aria-label={label}
                >
                  <Icon size={13} />
                </button>
              </Tooltip>
            ))}
            <Tooltip content="目标详情" side="top">
              <button
                type="button"
                onClick={() => setDetailOpen((o) => !o)}
                className={`${iconBtn} ${detailOpen ? "text-[var(--color-accent)]" : ""}`}
                aria-label="目标详情"
              >
                <Info size={13} />
              </button>
            </Tooltip>
            <Tooltip content="编辑目标" side="top">
              <button
                type="button"
                onClick={() => {
                  setDraft(goal.objective);
                  setEditing(true);
                }}
                disabled={pending}
                className={iconBtn}
                aria-label="编辑目标"
              >
                <Pencil size={13} />
              </button>
            </Tooltip>
            <Tooltip content="清除目标" side="top">
              <button
                type="button"
                onClick={() => void runAction(() => clear(sessionId))}
                disabled={pending}
                className={iconBtnDanger}
                aria-label="清除目标"
              >
                <Trash2 size={13} />
              </button>
            </Tooltip>
          </div>
        </div>
      </div>
    </div>
  );
}
