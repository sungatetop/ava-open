// 版本历史抽屉：发布版本列表（倒序）+ 快照只读预览 + 回滚确认。
// 数据源：versions REST（每次发布落 versions/<v>.json 快照，保留最近 20 版）；
// 回滚经 POST rollback 端点将草图替换为历史快照（发布指针不动，对齐 Dify 回滚语义）。

import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { motion, AnimatePresence } from "framer-motion";
import { Archive, Loader2, RotateCcw, X } from "lucide-react";
import { orchestrationApi } from "../../api/orchestration";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import { useToastStore } from "../../store/toastStore";
import { useNativeOverlayStore } from "../../store/nativeOverlayStore";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import { NODE_REGISTRY } from "./nodes/registry";
import { EASE_OUT } from "../../constants/motion";
import type { NodeType, PublishedSnapshot, VersionSummary } from "../../types/orchestration";

/** RFC3339 → 本地 yyyy-MM-dd HH:mm:ss（列表紧凑展示用 HH:mm:ss，详情补日期）。 */
function fmtDateTime(ts?: string | null): string {
  if (!ts) return "—";
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts;
  return d.toLocaleString("zh-CN", { hour12: false });
}

/** 抽屉内节点只读行（快照图为不可变历史，仅展示 label/类型）。 */
function SnapshotNodeRow({ label, nodeType }: { label: string; nodeType: NodeType | null }) {
  const Icon = nodeType
    ? (NODE_REGISTRY[nodeType]?.icon ?? NODE_REGISTRY.agent.icon)
    : NODE_REGISTRY.agent.icon;
  return (
    <div className="flex items-center gap-2 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5">
      <div className="flex h-5 w-5 shrink-0 items-center justify-center rounded bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
        <Icon size={11} />
      </div>
      <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-secondary)]">{label}</span>
    </div>
  );
}

export interface VersionHistoryDrawerProps {
  open: boolean;
  onClose: () => void;
  sessionId: string;
}

export function VersionHistoryDrawer({ open, onClose, sessionId }: VersionHistoryDrawerProps) {
  const currentSession = useOrchestrationStore((s) => s.currentSession);
  const addToast = useToastStore((s) => s.addToast);
  const pushNativeOverlay = useNativeOverlayStore((s) => s.push);
  const popNativeOverlay = useNativeOverlayStore((s) => s.pop);

  const [versions, setVersions] = useState<VersionSummary[]>([]);
  const [listLoading, setListLoading] = useState(false);
  const [selectedVersion, setSelectedVersion] = useState<number | null>(null);
  const [snapshot, setSnapshot] = useState<PublishedSnapshot | null>(null);
  const [snapshotLoading, setSnapshotLoading] = useState(false);
  const [snapshotError, setSnapshotError] = useState<string | null>(null);
  // 回滚确认弹窗目标版本（null = 关闭）。
  const [rollbackTarget, setRollbackTarget] = useState<number | null>(null);
  const [rollingBack, setRollingBack] = useState(false);

  const isRunning = currentSession?.status === "running";
  const publishedVersion = currentSession?.publish?.version ?? null;

  // 打开时拉取版本列表；重选默认最近一版。
  useEffect(() => {
    if (!open || !sessionId) return;
    let cancelled = false;
    setListLoading(true);
    orchestrationApi
      .listVersions(sessionId)
      .then((vs) => {
        if (cancelled) return;
        setVersions(vs);
        setSelectedVersion(vs[0]?.publish.version ?? null);
      })
      .catch((err) => {
        if (!cancelled) addToast("error", "版本列表加载失败", String(err));
      })
      .finally(() => {
        if (!cancelled) setListLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, sessionId]);

  // 选中版本 → 拉取快照详情（含图，只读）。
  useEffect(() => {
    if (!open || !sessionId || selectedVersion === null) {
      setSnapshot(null);
      return;
    }
    let cancelled = false;
    setSnapshotLoading(true);
    setSnapshotError(null);
    orchestrationApi
      .getVersion(sessionId, selectedVersion)
      .then((s) => {
        if (!cancelled) setSnapshot(s);
      })
      .catch((err) => {
        if (!cancelled) setSnapshotError(String(err));
      })
      .finally(() => {
        if (!cancelled) setSnapshotLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, sessionId, selectedVersion]);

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

  /** 回滚：POST rollback → 重载草图（画布随 currentSession effect 同步）。 */
  const doRollback = async () => {
    if (rollbackTarget === null || !sessionId) return;
    setRollingBack(true);
    try {
      await orchestrationApi.rollbackVersion(sessionId, rollbackTarget);
      addToast("success", `已回滚到 v${rollbackTarget}`, "当前草稿已替换为该版本快照。");
      setRollbackTarget(null);
      onClose();
      await useOrchestrationStore.getState().loadSession(sessionId);
    } catch (err) {
      addToast("error", "回滚失败", String(err));
    } finally {
      setRollingBack(false);
    }
  };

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
          aria-label="版本历史"
        >
          {/* 头部 */}
          <div className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-4">
            <div className="flex items-center gap-2">
              <Archive size={15} className="text-[var(--color-accent)]" />
              <span className="text-13 font-semibold text-[var(--color-text-primary)]">版本历史</span>
              <span className="text-11 text-[var(--color-text-tertiary)]">保留最近 20 版</span>
            </div>
            <button
              onClick={onClose}
              aria-label="关闭"
              className="rounded-sm p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <X size={16} />
            </button>
          </div>

          {/* 版本列表（version 倒序） */}
          <div className="max-h-48 shrink-0 overflow-y-auto border-b border-[var(--color-border-subtle)] p-2 custom-scrollbar">
            {listLoading && (
              <div className="flex items-center justify-center gap-1.5 py-3 text-12 text-[var(--color-text-tertiary)]">
                <Loader2 size={12} className="animate-spin" />
                加载中…
              </div>
            )}
            {!listLoading && versions.length === 0 && (
              <div className="px-2 py-3 text-center text-12 text-[var(--color-text-tertiary)]">
                暂无发布版本（发布后自动记录快照）
              </div>
            )}
            <div className="space-y-1">
              {versions.map((v) => {
                const active = v.publish.version === selectedVersion;
                const isPublished = v.publish.version === publishedVersion;
                return (
                  <button
                    key={v.publish.version}
                    onClick={() => setSelectedVersion(v.publish.version)}
                    className={`flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors ${
                      active
                        ? "bg-[var(--color-accent-subtle)]"
                        : "hover:bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    <span className="shrink-0 rounded-full bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-semibold tabular-nums text-[var(--color-text-secondary)]">
                      v{v.publish.version}
                    </span>
                    {isPublished && (
                      <span className="shrink-0 rounded-full bg-[var(--color-success-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-success)]">
                        当前发布
                      </span>
                    )}
                    <span className="min-w-0 flex-1 truncate text-11 text-[var(--color-text-tertiary)]">
                      {fmtDateTime(v.publish.published_at)}
                    </span>
                    <span className="shrink-0 text-11 tabular-nums text-[var(--color-text-tertiary)]">
                      {v.node_count} 节点 · {v.edge_count} 连线
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* 快照详情（只读预览） */}
          <div className="min-h-0 flex-1 overflow-y-auto p-3 custom-scrollbar">
            {snapshotLoading && (
              <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">加载中…</div>
            )}
            {snapshotError && (
              <div className="rounded-md bg-[var(--color-error-subtle)] px-2.5 py-1.5 text-12 text-[var(--color-error)]">
                {snapshotError}
              </div>
            )}
            {!snapshotLoading && !snapshotError && snapshot && (
              <>
                {/* 发布元信息 */}
                <div className="mb-2 px-1">
                  <div className="flex items-center gap-2 text-11 font-semibold text-[var(--color-text-tertiary)]">
                    <span className="tabular-nums">v{snapshot.publish.version}</span>
                    <span className="tabular-nums">{fmtDateTime(snapshot.publish.published_at)}</span>
                  </div>
                  {snapshot.publish.note && (
                    <div className="mt-1 whitespace-pre-wrap break-words text-11 leading-relaxed text-[var(--color-text-secondary)]">
                      {snapshot.publish.note}
                    </div>
                  )}
                </div>

                {/* 快照节点清单 */}
                <div className="space-y-1.5">
                  {snapshot.graph.nodes.map((n) => (
                    <SnapshotNodeRow key={n.id} label={n.label} nodeType={n.node_type} />
                  ))}
                </div>
              </>
            )}
            {!snapshotLoading && !snapshotError && !snapshot && (
              <div className="py-6 text-center text-12 text-[var(--color-text-tertiary)]">选择一个版本查看快照</div>
            )}
          </div>

          {/* 底部操作：回滚到选中版本 */}
          <div className="shrink-0 border-t border-[var(--color-border-subtle)] p-3">
            <Tooltip
              content={isRunning ? "编排执行中，不能回滚" : "将当前草稿替换为选中版本快照"}
              wrapperClassName="block w-full"
            >
              <button
                onClick={() => setRollbackTarget(selectedVersion)}
                disabled={selectedVersion === null || isRunning}
                className="flex w-full items-center justify-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-2 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
              >
                <RotateCcw size={13} />
                回滚到此版本
              </button>
            </Tooltip>
          </div>
        </motion.aside>

        {/* 回滚确认（前端模态；执行中/版本无效时不弹） */}
        <Modal
          isOpen={rollbackTarget !== null && !isRunning}
          onClose={() => setRollbackTarget(null)}
          onConfirm={() => void doRollback()}
          title="回滚确认"
          type="warning"
          confirmText={rollingBack ? "回滚中…" : "确认回滚"}
          isLoading={rollingBack}
          message={`将把当前草稿替换为 v${rollbackTarget ?? ""} 的快照，未保存的草稿修改将丢失。已发布版本不受影响，确定回滚吗？`}
        />
      </div>
    </AnimatePresence>,
    document.body,
  );
}
