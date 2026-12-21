// Worktree 发布面板：在 Canvas「审查」标签的发布页签内展示。
// 发布请求走 ava-server 受信层（ADR-001 D2：agent 工具面零发布工具，凭据不出宿主）。

import { useCallback, useEffect, useMemo, useState } from "react";
import { GitBranch, Rocket, RefreshCw } from "lucide-react";
import { apiErrorMessage } from "../../api/client";
import {
  worktreesApi,
  type PublishOutcome,
  type PublishReceipt,
  type ReceiptRejection,
} from "../../api/worktrees";
import { useToastStore } from "../../store/toastStore";

interface WorktreePublishPanelProps {
  workspacePath: string;
}

/** 从 worktree 路径提取 slug（`<repo>/.agents/worktrees/<slug>`）；非 worktree 路径返回 null。 */
function worktreeSlug(path: string): string | null {
  const m = /[\\/]\.agents[\\/]worktrees[\\/]([^\\/]+)[\\/]?$/i.exec(path.trim());
  return m ? m[1] : null;
}

/** 拒绝原因的用户可读文案。 */
function rejectionText(reason: ReceiptRejection): string {
  if (reason === "non_fast_forward") return "远端分支已分叉（非快进），需人工合并后再发布";
  if (reason === "lease_mismatch") return "远端 tip 与预期不一致（lease 校验失败），远端未改动";
  if (typeof reason === "object" && "head_mismatch" in reason) {
    const observed = reason.head_mismatch.observed_remote_head ?? "（远端不存在该分支）";
    return `本地 head 与远端不一致（本地 ${reason.head_mismatch.expected_local_head.slice(0, 12)} / 远端 ${observed.slice(0, 12)}）`;
  }
  if (typeof reason === "object" && "remote_rejected" in reason) {
    return `远端拒绝：${reason.remote_rejected}`;
  }
  return "发布被拒绝";
}

/** 结果摘要文案与语气。 */
function outcomeSummary(outcome: PublishOutcome): { text: string; tone: "success" | "warning" | "error" } {
  if (outcome.outcome === "published") {
    return { text: `已发布，远端 head ${outcome.observed_head.slice(0, 12)}`, tone: "success" };
  }
  if (outcome.outcome === "rejected") {
    return { text: `已拒绝：${rejectionText(outcome.reason)}`, tone: "error" };
  }
  return { text: "结果未知（超时或断连），请人工核对远端分支", tone: "warning" };
}

function toneClass(tone: "success" | "warning" | "error"): string {
  if (tone === "success") return "text-[var(--color-success)]";
  if (tone === "warning") return "text-[var(--color-warning)]";
  return "text-[var(--color-error)]";
}

export function WorktreePublishPanel({ workspacePath }: WorktreePublishPanelProps) {
  const slug = useMemo(() => worktreeSlug(workspacePath), [workspacePath]);
  const [branch, setBranch] = useState(slug ? `worktree/${slug}` : "");
  const [expectedHead, setExpectedHead] = useState("");
  const [publishing, setPublishing] = useState(false);
  const [receipts, setReceipts] = useState<PublishReceipt[]>([]);
  const [loadingReceipts, setLoadingReceipts] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setBranch(slug ? `worktree/${slug}` : "");
    setExpectedHead("");
    setError(null);
  }, [slug]);

  const loadReceipts = useCallback(async () => {
    if (!slug) return;
    setLoadingReceipts(true);
    try {
      const res = await worktreesApi.receipts(workspacePath);
      setReceipts(res.receipts);
    } catch {
      // 收据列表加载失败不阻塞发布入口，仅置空。
      setReceipts([]);
    } finally {
      setLoadingReceipts(false);
    }
  }, [slug, workspacePath]);

  useEffect(() => {
    void loadReceipts();
  }, [loadReceipts]);

  const handlePublish = useCallback(async () => {
    const trimmedBranch = branch.trim();
    if (!trimmedBranch) {
      setError("请填写目标分支名");
      return;
    }
    setPublishing(true);
    setError(null);
    try {
      const head = expectedHead.trim();
      const receipt = await worktreesApi.publish({
        worktree_path: workspacePath,
        branch: trimmedBranch,
        expected_head: head ? head : null,
      });
      const summary = outcomeSummary(receipt);
      useToastStore
        .getState()
        .addToast(summary.tone, "Worktree 发布", summary.text);
      await loadReceipts();
    } catch (e) {
      const message = apiErrorMessage(e);
      setError(message);
      useToastStore.getState().addToast("error", "发布失败", message);
    } finally {
      setPublishing(false);
    }
  }, [branch, expectedHead, workspacePath, loadReceipts]);

  if (!slug) {
    return (
      <div className="py-10 text-center text-12 text-[var(--color-text-tertiary)]">
        当前工作区不是 worktree（需位于 &lt;repo&gt;/.agents/worktrees/&lt;slug&gt;），无法发布
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <div className="rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3">
        <div className="mb-2 flex items-center gap-2">
          <Rocket size={13} className="text-[var(--color-accent)]" />
          <h4 className="text-12 font-semibold text-[var(--color-text-primary)]">
            受信发布到 origin
          </h4>
        </div>
        <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
          发布由 ava-server 受信层执行（凭据存于 secrets 的 <code className="font-mono">git:&lt;host&gt;</code>），
          不会进入 agent 环境。
        </p>
        <div className="space-y-2">
          <label className="block text-11 text-[var(--color-text-secondary)]">
            目标分支
            <input
              type="text"
              value={branch}
              onChange={(e) => setBranch(e.target.value)}
              placeholder="worktree/<slug>"
              className="mt-1 h-8 w-full field px-2.5 font-mono text-12 text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
            />
          </label>
          <label className="block text-11 text-[var(--color-text-secondary)]">
            预期远端 head（可选，CAS 安全网）
            <input
              type="text"
              value={expectedHead}
              onChange={(e) => setExpectedHead(e.target.value)}
              placeholder="留空表示不校验；填写后远端 tip 不一致将拒绝"
              className="mt-1 h-8 w-full field px-2.5 font-mono text-12 text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
            />
          </label>
        </div>
        {error && <p className="mt-2 text-11 text-[var(--color-error)]">{error}</p>}
        <div className="mt-3 flex justify-end">
          <button
            type="button"
            disabled={publishing}
            onClick={() => void handlePublish()}
            className="btn btn-primary btn-sm"
          >
            {publishing ? "发布中…" : "发布"}
          </button>
        </div>
      </div>

      <div>
        <div className="mb-1 flex items-center justify-between">
          <h4 className="flex items-center gap-1 text-11 font-semibold text-[var(--color-text-tertiary)]">
            <GitBranch size={12} /> 发布收据
          </h4>
          <button
            type="button"
            onClick={() => void loadReceipts()}
            aria-label="刷新收据"
            className="grid h-6 w-6 place-items-center rounded text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
          >
            <RefreshCw size={12} className={loadingReceipts ? "animate-spin" : ""} />
          </button>
        </div>
        {receipts.length === 0 && (
          <p className="py-6 text-center text-11 text-[var(--color-text-quaternary)]">暂无发布收据</p>
        )}
        <div className="space-y-1">
          {receipts.map((r) => {
            const summary = outcomeSummary(r);
            return (
              <div
                key={r.op_id}
                className="rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2 text-11"
              >
                <div className="flex items-center gap-2">
                  <span className="min-w-0 flex-1 truncate font-mono text-[var(--color-text-primary)]">
                    {r.branch}
                  </span>
                  <span className={`shrink-0 font-medium ${toneClass(summary.tone)}`}>
                    {r.outcome === "published" ? "已发布" : r.outcome === "rejected" ? "已拒绝" : "未知"}
                  </span>
                </div>
                <div className="mt-0.5 text-[var(--color-text-tertiary)]">{summary.text}</div>
                <div className="mt-0.5 text-[var(--color-text-quaternary)]">
                  {r.timestamp} · {r.credential_host}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
