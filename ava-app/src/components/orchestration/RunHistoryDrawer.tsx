// 运行历史抽屉：run 摘要列表 + journal 回放（Agent 流式全文 / 工具调用 / 耗时用量）。
// 数据源：runs REST（state.json 摘要）+ getRun 详情（journal.jsonl 回放）；
// 与画布实时流（nodeStreams）解耦，历史回放只读 journal，不依赖 WS。

import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { motion, AnimatePresence } from "framer-motion";
import { History, Wrench, X } from "lucide-react";
import { orchestrationApi } from "../../api/orchestration";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import { useNativeOverlayStore } from "../../store/nativeOverlayStore";
import { fmtDuration } from "../../utils/duration";
import { NODE_REGISTRY } from "./nodes/registry";
import { EASE_OUT } from "../../constants/motion";
import type {
  NodeToolTrace,
  NodeType,
  RunDetail,
  RunJournalEvent,
  SessionStatus,
  UsageStats,
} from "../../types/orchestration";

/** 单节点回放块（journal 事件按 node 聚合后的有序视图）。 */
interface ReplayNodeBlock {
  nodeId: string;
  label: string;
  nodeType: NodeType | null;
  startedTs?: string;
  finishedTs?: string;
  durationMs?: number;
  usage?: UsageStats | null;
  error?: string;
  /** Agent 流式文本（agent_delta 按 journal 顺序拼接）。 */
  text: string;
  tools: NodeToolTrace[];
}

/** journal 事件流 → 按 node 聚合的回放块（保持首次出现顺序，agent_delta 顺序拼接）。 */
function buildReplay(
  journal: RunJournalEvent[],
  metaOf: (id: string) => { label: string; type: NodeType | null },
): ReplayNodeBlock[] {
  const blocks = new Map<string, ReplayNodeBlock>();
  const order: string[] = [];
  const ensure = (nodeId: string): ReplayNodeBlock => {
    let b = blocks.get(nodeId);
    if (!b) {
      const meta = metaOf(nodeId);
      b = { nodeId, label: meta.label, nodeType: meta.type, text: "", tools: [] };
      blocks.set(nodeId, b);
      order.push(nodeId);
    }
    return b;
  };
  for (const ev of journal) {
    switch (ev.type) {
      case "node_started":
        ensure(ev.node_id).startedTs = ev.ts;
        break;
      case "node_completed": {
        const b = ensure(ev.node_id);
        b.finishedTs = ev.ts;
        b.durationMs = ev.duration_ms;
        b.usage = ev.usage ?? null;
        break;
      }
      case "node_failed": {
        const b = ensure(ev.node_id);
        b.finishedTs = ev.ts;
        b.error = ev.error;
        break;
      }
      case "tool_call":
        ensure(ev.node_id).tools.push({
          ts: ev.ts,
          tool: ev.tool,
          phase: ev.phase,
          status: ev.status ?? null,
        });
        break;
      case "agent_delta":
        ensure(ev.node_id).text += ev.delta;
        break;
      case "interaction_request":
        break; // 回放暂不展示交互请求
      case "human_input_requested":
      case "human_input_submitted":
        break; // HITL 表单事件：等待状态经 run 徽标表达，回放暂不展开表单内容
      case "iteration_round":
        break; // 迭代轮次事件：容器进度由 runState.iterations 表达，回放不展开轮次明细
    }
  }
  return order.map((id) => blocks.get(id)!);
}

/** RFC3339 → 本地 HH:mm:ss。 */
function fmtTime(ts?: string | null): string {
  if (!ts) return "";
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

/** 运行状态 → 徽标样式。 */
function statusBadge(status: SessionStatus): { text: string; cls: string } | null {
  switch (status) {
    case "running":
      return { text: "运行中", cls: "bg-[var(--color-info-subtle)] text-[var(--color-info)]" };
    case "completed":
      return { text: "完成", cls: "bg-[var(--color-success-subtle)] text-[var(--color-success)]" };
    case "failed":
      return { text: "失败", cls: "bg-[var(--color-error-subtle)] text-[var(--color-error)]" };
    case "interrupted":
      return { text: "已中断", cls: "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]" };
    case "partial_succeeded":
      return { text: "部分成功", cls: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]" };
    case "awaiting_input":
      return { text: "等待输入", cls: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]" };
    default:
      return null;
  }
}

/** 节点回放块。 */
function ReplayBlock({ block }: { block: ReplayNodeBlock }) {
  const Icon = block.nodeType
    ? (NODE_REGISTRY[block.nodeType]?.icon ?? NODE_REGISTRY.agent.icon)
    : NODE_REGISTRY.agent.icon;
  const failed = !!block.error;

  return (
    <div
      className={`rounded-lg border bg-[var(--color-bg-settings-card)] ${
        failed ? "border-[var(--color-error)]" : "border-[var(--color-border-subtle)]"
      }`}
    >
      {/* 头部：节点名 + 耗时/用量 */}
      <div className="flex items-center gap-2 border-b border-[var(--color-border-subtle)] px-3 py-2">
        <div className="flex h-5 w-5 shrink-0 items-center justify-center rounded bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
          <Icon size={11} />
        </div>
        <span className="min-w-0 flex-1 truncate text-12 font-semibold text-[var(--color-text-primary)]">
          {block.label}
        </span>
        {block.durationMs !== undefined && (
          <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
            {fmtDuration(block.durationMs)}
          </span>
        )}
        {block.usage && (
          <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
            {block.usage.total_tokens} tokens
          </span>
        )}
      </div>

      <div className="space-y-1.5 px-3 py-2">
        {/* 工具调用轨迹 */}
        {block.tools.map((t, i) => {
          const running = t.phase === "started";
          const isFailed = !running && /err|fail/i.test(t.status ?? "");
          return (
            <div key={i} className="flex items-center gap-1.5 text-11 text-[var(--color-text-tertiary)]">
              <Wrench
                size={10}
                className={`shrink-0 ${
                  running
                    ? "text-[var(--color-info)]"
                    : isFailed
                      ? "text-[var(--color-error)]"
                      : "text-[var(--color-success)]"
                }`}
              />
              <span className="truncate font-semibold text-[var(--color-text-secondary)]">{t.tool}</span>
              <span className="shrink-0">{running ? "调用中" : isFailed ? "失败" : "完成"}</span>
              <span className="ml-auto shrink-0 tabular-nums">{fmtTime(t.ts)}</span>
            </div>
          );
        })}

        {/* Agent 流式全文（journal agent_delta 拼接） */}
        {block.text && (
          <div className="max-h-56 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] px-2.5 py-2 text-12 leading-relaxed text-[var(--color-text-secondary)]">
            {block.text}
          </div>
        )}

        {/* 失败错误（限高可滚动，避免长错误撑爆回放块） */}
        {failed && (
          <div className="max-h-40 overflow-y-auto rounded-md bg-[var(--color-error-subtle)] px-2.5 py-1.5 text-11 leading-relaxed text-[var(--color-error)]">
            {block.error}
          </div>
        )}
      </div>
    </div>
  );
}

export interface RunHistoryDrawerProps {
  open: boolean;
  onClose: () => void;
  sessionId: string;
}

export function RunHistoryDrawer({ open, onClose, sessionId }: RunHistoryDrawerProps) {
  const runs = useOrchestrationStore((s) => s.runs);
  const fetchRuns = useOrchestrationStore((s) => s.fetchRuns);
  const currentSession = useOrchestrationStore((s) => s.currentSession);
  const liveRun = useOrchestrationStore((s) => s.runState);
  const pushNativeOverlay = useNativeOverlayStore((s) => s.push);
  const popNativeOverlay = useNativeOverlayStore((s) => s.pop);

  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [detail, setDetail] = useState<RunDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);

  // 打开时刷新 run 列表；列表就绪后默认选中最近一次。
  useEffect(() => {
    if (!open || !sessionId) return;
    void fetchRuns(sessionId);
  }, [open, sessionId, fetchRuns]);

  useEffect(() => {
    if (!open) return;
    if (selectedRunId && runs.some((r) => r.run_id === selectedRunId)) return;
    setSelectedRunId(runs[0]?.run_id ?? null);
  }, [open, runs, selectedRunId]);

  // 选中 run 拉取 journal 详情。
  useEffect(() => {
    if (!open || !sessionId || !selectedRunId) {
      setDetail(null);
      return;
    }
    // 实时 run：以 WS runState 为权威，直接回填最近摘要（不重复拉取 journal）。
    if (liveRun && liveRun.run_id === selectedRunId) {
      setDetail({ state: liveRun, journal: [] });
      setDetailLoading(false);
      setDetailError(null);
      return;
    }
    let cancelled = false;
    setDetailLoading(true);
    setDetailError(null);
    orchestrationApi
      .getRun(sessionId, selectedRunId)
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch((err) => {
        if (!cancelled) setDetailError(String(err));
      })
      .finally(() => {
        if (!cancelled) setDetailLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, sessionId, selectedRunId, liveRun]);

  // 打开期间隐藏 Tauri 原生 Webview（原生层恒在 DOM 之上，会盖住本抽屉）。
  useEffect(() => {
    if (!open) return;
    pushNativeOverlay();
    return () => popNativeOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // Esc 关闭。
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener("keydown", onKey, true);
    return () => document.removeEventListener("keydown", onKey, true);
  }, [open, onClose]);

  // node_id → 展示名/类型（图定义态；图后续被编辑时旧 run 的节点可能缺失，退回 node_id）。
  const metaOf = useMemo(() => {
    const map = new Map<string, { label: string; type: NodeType | null }>();
    currentSession?.graph.nodes.forEach((n) => map.set(n.id, { label: n.label, type: n.node_type }));
    return (id: string) => map.get(id) ?? { label: id, type: null };
  }, [currentSession]);

  const replayBlocks = useMemo(
    () => (detail ? buildReplay(detail.journal, metaOf) : []),
    [detail, metaOf],
  );

  // 实时 run 判定：detail 来自 WS runState（无 journal）且仍在运行。
  const isLive = !!detail && !!liveRun && detail.state.run_id === liveRun.run_id && liveRun.status === "running";
  // 实时视图：node_id → 状态徽标（无 journal 时直接由 runState 驱动）。
  const liveBlocks = useMemo(() => {
    if (!detail || !isLive) return [];
    const order = Object.keys(detail.state.node_status);
    return order.map((nodeId) => {
      const meta = metaOf(nodeId);
      const status = detail.state.node_status[nodeId];
      return {
        nodeId,
        label: meta.label,
        nodeType: meta.type,
        status,
        error: detail.state.node_errors[nodeId],
        durationMs: detail.state.node_durations_ms[nodeId],
        usage: detail.state.node_usage?.[nodeId],
      };
    });
  }, [detail, isLive, metaOf]);

  if (!open) return null;

  return createPortal(
    <AnimatePresence>
      <div className="fixed inset-0 z-[var(--z-modal-backdrop)]" role="presentation">
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onClick={onClose}
          className="absolute inset-0 bg-[var(--overlay-backdrop)] theme-transition"
          aria-hidden="true"
        />
        <motion.aside
          initial={{ x: "100%" }}
          animate={{ x: 0 }}
          exit={{ x: "100%" }}
          transition={{ type: "tween", duration: 0.24, ease: EASE_OUT }}
          className="absolute right-0 top-0 flex h-full w-[460px] max-w-[92vw] flex-col bg-[var(--color-bg-panel)] shadow-[var(--shadow-float)] theme-transition"
          role="dialog"
          aria-modal="true"
          aria-label="运行历史"
        >
          {/* 头部 */}
          <div className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-4">
            <div className="flex items-center gap-2">
              <History size={15} className="text-[var(--color-accent)]" />
              <span className="text-13 font-semibold text-[var(--color-text-primary)]">运行历史</span>
            </div>
            <button
              onClick={onClose}
              aria-label="关闭"
              className="rounded-sm p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <X size={16} />
            </button>
          </div>

          {/* run 列表 */}
          <div className="max-h-40 shrink-0 overflow-y-auto border-b border-[var(--color-border-subtle)] p-2 custom-scrollbar">
            {runs.length === 0 && (
              <div className="px-2 py-3 text-center text-12 text-[var(--color-text-tertiary)]">
                暂无运行记录
              </div>
            )}
            <div className="space-y-1">
              {runs.map((r) => {
                const badge = statusBadge(r.status);
                const active = r.run_id === selectedRunId;
                return (
                  <button
                    key={r.run_id}
                    onClick={() => setSelectedRunId(r.run_id)}
                    className={`flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors ${
                      active
                        ? "bg-[var(--color-accent-subtle)]"
                        : "hover:bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    {badge && (
                      <span className={`shrink-0 rounded-full px-1.5 py-0.5 text-11 font-semibold ${badge.cls}`}>
                        {badge.text}
                      </span>
                    )}
                    <span className="min-w-0 flex-1 truncate text-11 text-[var(--color-text-tertiary)]">
                      {r.run_id.slice(0, 8)}
                    </span>
                    <span className="shrink-0 text-11 tabular-nums text-[var(--color-text-tertiary)]">
                      {fmtTime(r.started_at)}
                    </span>
                    <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
                      {r.usage.total_tokens} tokens
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* 详情（journal 回放） */}
          <div className="min-h-0 flex-1 overflow-y-auto p-3 custom-scrollbar">
            {detailLoading && (
              <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">加载中…</div>
            )}
            {detailError && (
              <div className="rounded-md bg-[var(--color-error-subtle)] px-2.5 py-1.5 text-12 text-[var(--color-error)]">
                {detailError}
              </div>
            )}
            {!detailLoading && !detailError && detail && (
              <>
                {/* 总览：墙钟 + 用量 + 实时徽标 */}
                <div className="mb-2 flex items-center gap-2 px-1 text-11 font-semibold text-[var(--color-text-tertiary)]">
                  {detail.state.started_at && (
                    <span className="tabular-nums">{fmtTime(detail.state.started_at)}</span>
                  )}
                  {detail.state.finished_at && detail.state.started_at && (
                    <span className="tabular-nums">
                      → {fmtTime(detail.state.finished_at)}
                    </span>
                  )}
                  {isLive && (
                    <span className="inline-flex items-center gap-1 rounded-full bg-[var(--color-info-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-info)]">
                      <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-[var(--color-info)]" />
                      实时
                    </span>
                  )}
                  <span className="ml-auto">{detail.state.usage.total_tokens} tokens</span>
                </div>
                {isLive ? (
                  <div className="space-y-2">
                    {liveBlocks.length === 0 ? (
                      <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">
                        等待节点状态推送…
                      </div>
                    ) : (
                      liveBlocks.map((b) => (
                        <div
                          key={b.nodeId}
                          className={`flex items-center gap-2 rounded-lg border px-3 py-2 ${
                            b.status === "failed"
                              ? "border-[var(--color-error)] bg-[var(--color-error-subtle)]"
                              : "border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)]"
                          }`}
                        >
                          <span className="min-w-0 flex-1 truncate text-12 font-semibold text-[var(--color-text-primary)]">
                            {b.label}
                          </span>
                          {b.status === "running" && (
                            <span className="rounded-full bg-[var(--color-info-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-info)]">
                              运行中
                            </span>
                          )}
                          {b.status === "completed" && (
                            <span className="rounded-full bg-[var(--color-success-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-success)]">
                              完成
                            </span>
                          )}
                          {b.status === "failed" && (
                            <span className="rounded-full bg-[var(--color-error-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-error)]">
                              失败
                            </span>
                          )}
                          {b.durationMs !== undefined && (
                            <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
                              {fmtDuration(b.durationMs)}
                            </span>
                          )}
                          {b.usage && (
                            <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
                              {b.usage.total_tokens} tokens
                            </span>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                ) : replayBlocks.length === 0 ? (
                  <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">
                    该运行无 journal 记录
                  </div>
                ) : (
                  <div className="space-y-2">
                    {replayBlocks.map((b) => (
                      <ReplayBlock key={b.nodeId} block={b} />
                    ))}
                  </div>
                )}
              </>
            )}
            {!detailLoading && !detailError && !detail && selectedRunId === null && runs.length > 0 && (
              <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">选择一次运行查看回放</div>
            )}
          </div>
        </motion.aside>
      </div>
    </AnimatePresence>,
    document.body,
  );
}
