import { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  CheckCheck,
  Info,
  Pause,
  Pencil,
  Play,
  RotateCcw,
  Target,
  Trash2,
  X,
} from "lucide-react";
import { useGoalStore } from "../../store/goalStore";
import { GOAL_MAX_TURNS, GOAL_STATUS_LABELS, GoalCommand } from "../../types/goal";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";

/** 图标按钮统一样式（对齐 dsh GoalBar：纯图标 + Tooltip + aria-label）。 */
const iconBtn =
  "flex h-6 w-6 items-center justify-center rounded text-[var(--color-text-secondary)] " +
  "hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] " +
  "disabled:pointer-events-none disabled:opacity-50";

const iconBtnDanger = `${iconBtn} hover:text-[var(--color-danger)]`;

/** 活跃时长格式化（排除暂停区间）。 */
function fmtElapsed(ms: number): string {
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

/**
 * 对话输入区上方的常驻目标条（GoalBar，对齐 dsh ui-goal）：
 * 主条只承载「阶段标签 + 目标 + 动作图标」，轮次/token/耗时等统计收进详情
 * 浮层；loading/无目标/complete 一律不渲染（完成即消失）。
 * 每个非终态都有操作出口：active→暂停/完成，paused/blocked→恢复，
 * max_turns→继续，budget_limited→提预算（详情面板编辑）。
 */
export function GoalBar() {
  const goal = useGoalStore((s) => s.goal);
  const sessionId = useGoalStore((s) => s.sessionId);
  const load = useGoalStore((s) => s.load);
  const editGoal = useGoalStore((s) => s.editGoal);
  const transition = useGoalStore((s) => s.transition);
  const clear = useGoalStore((s) => s.clear);

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [pending, setPending] = useState(false);
  const pendingRef = useRef(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [detailOpen, setDetailOpen] = useState(false);
  const detailRef = useRef<HTMLDivElement | null>(null);
  const [budgetDraft, setBudgetDraft] = useState("");

  // 挂载时拉取一次目标状态；此后经 goal_updated 事件实时刷新。
  useEffect(() => {
    void load(sessionId);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load]);

  // 目标内容/状态变化时重置本地编辑与错误态（防止残留草稿覆写新目标）。
  useEffect(() => {
    setEditing(false);
    setActionError(null);
  }, [goal?.objective, goal?.status]);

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

  if (!goal || goal.status === "complete") return null;

  const commitEdit = async () => {
    const next = draft.trim();
    if (!next) return;
    const ok = await runAction(() => editGoal(next, goal.token_budget ?? undefined, sessionId));
    if (ok) setEditing(false);
  };

  const openDetail = () => {
    setBudgetDraft(goal.token_budget?.toString() ?? "");
    setDetailOpen(true);
  };

  const commitBudget = async () => {
    const trimmed = budgetDraft.trim();
    const parsed = trimmed === "" ? undefined : Number(trimmed);
    if (parsed !== undefined && (!Number.isFinite(parsed) || parsed <= 0)) {
      setActionError("Token 预算需为正数或留空（留空 = 不变）");
      return;
    }
    const ok = await runAction(() => editGoal(goal.objective, parsed, sessionId));
    if (ok) setDetailOpen(false);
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

  // 每个非终态的操作出口（blocked 复用 resume：后端允许 paused/blocked 恢复）。
  const statusActions: { cmd: GoalCommand; label: string; Icon: typeof Pause }[] = [];
  if (goal.status === "active") {
    statusActions.push({ cmd: "pause", label: "暂停", Icon: Pause });
    statusActions.push({ cmd: "complete", label: "完成", Icon: Check });
  } else if (goal.status === "paused" || goal.status === "blocked") {
    statusActions.push({ cmd: "resume", label: "恢复", Icon: Play });
  } else if (goal.status === "max_turns") {
    statusActions.push({ cmd: "continue", label: "继续", Icon: RotateCcw });
  }

  const elapsed =
    goal.accumulated_active_ms +
    (goal.status === "active" ? Date.now() - goal.start_time_ms : 0);

  // 外层容器与对话输入区对齐；主条只留 标签 + 目标 + 动作（信息分层对齐 dsh）。
  return (
    <div className="px-5 lg:px-8">
      <div className="relative mx-auto mb-1 max-w-[800px]" ref={detailRef}>
        {/* 详情浮层：统计 + 提预算（向上弹出）。 */}
        <PopoverPanel
          open={detailOpen}
          dir="up"
          className="absolute bottom-full right-0 z-20 mb-1.5 w-[320px] rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3 shadow-lg"
        >
          <div className="grid grid-cols-2 gap-x-4 gap-y-1.5 text-11 text-[var(--color-text-secondary)]">
            <span>状态</span>
            <span className="text-right text-[var(--color-text-primary)]">{GOAL_STATUS_LABELS[goal.status]}</span>
            <span>轮次</span>
            <span className="text-right text-[var(--color-text-primary)]">
              {goal.turns_executed} / {GOAL_MAX_TURNS}
            </span>
            <span>Token 用量</span>
            <span className="text-right text-[var(--color-text-primary)]">
              {goal.tokens_used}
              {goal.token_budget != null ? ` / ${goal.token_budget}` : ""}
            </span>
            <span>活跃时长</span>
            <span className="text-right text-[var(--color-text-primary)]">{fmtElapsed(elapsed)}</span>
          </div>
          {/* 预算编辑：budget_limited 的恢复出口（提额后后端自动复活回 active）。 */}
          <div className="mt-2 flex items-center gap-1.5 border-t border-[var(--color-border-default)] pt-2">
            <span className="shrink-0 text-11 text-[var(--color-text-secondary)]">
              Token 预算{goal.status === "budget_limited" ? "（提高以继续）" : ""}
            </span>
            <input
              value={budgetDraft}
              onChange={(e) => setBudgetDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitBudget();
              }}
              className="min-w-0 flex-1 field-xs px-1.5 py-0.5 text-11 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
              placeholder="留空 = 不变"
              aria-label="Token 预算"
              inputMode="decimal"
            />
            <Tooltip content="保存预算" side="top">
              <button
                type="button"
                onClick={() => void commitBudget()}
                disabled={pending}
                className={`${iconBtn} h-5 w-5`}
                aria-label="保存预算"
              >
                <CheckCheck size={12} />
              </button>
            </Tooltip>
          </div>
        </PopoverPanel>

        {/* 主条：阶段标签 + 目标 + 动作图标。 */}
        <div className="flex items-center gap-2 rounded-lg bg-[var(--color-bg-panel)] px-2.5 py-1.5 shadow-sm">
          <Target size={14} className="shrink-0 text-[var(--color-accent)]" aria-hidden />
          <Tooltip
            content={goal.last_block_reason ?? ""}
            variant="multiline"
            disabled={goal.status !== "blocked" || !goal.last_block_reason}
            side="top"
            wrapperClassName="inline-flex shrink-0"
          >
            <span
              className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1 py-0.5 text-11 text-[var(--color-accent)]"
            >
              {GOAL_STATUS_LABELS[goal.status]}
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
            {goal.status === "budget_limited" && (
              <Tooltip content="提高预算以继续" side="top">
                <button
                  type="button"
                  onClick={openDetail}
                  disabled={pending}
                  className={iconBtn}
                  aria-label="提高预算以继续"
                >
                  <RotateCcw size={13} />
                </button>
              </Tooltip>
            )}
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
