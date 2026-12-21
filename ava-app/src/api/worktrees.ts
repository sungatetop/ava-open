// Worktree 发布（Host-side publish）API。
// 对接 ava-server 的 /v1/worktrees/publish* 端点（ADR-001 D2：发布走宿主受信层）。

import { api } from "./client";

/** POST /v1/worktrees/publish 请求体。 */
export interface PublishRequest {
  /** worktree 绝对路径（须为 <repo>/.agents/worktrees/<slug>）。 */
  worktree_path: string;
  /** 目标分支名（仅允许 refs/heads/ 普通分支名）。 */
  branch: string;
  /** CAS 安全网：期望的本地 head，不一致时拒绝且远端不变。 */
  expected_head?: string | null;
}

/** 拒绝原因（serde 外部标签 + snake_case，与 Rust 侧 ReceiptRejection 镜像）。 */
export type ReceiptRejection =
  | "non_fast_forward"
  | "lease_mismatch"
  | { head_mismatch: { expected_local_head: string; observed_remote_head: string | null } }
  | { remote_rejected: string };

/** 发布结果（与 Rust 侧 PublishReceiptOutcome 的 tagged/flatten 序列化镜像）。 */
export type PublishOutcome =
  | { outcome: "published"; observed_head: string }
  | { outcome: "rejected"; reason: ReceiptRejection }
  | { outcome: "unknown" };

/** 发布收据（落盘于 <repo>/.agents/worktree-state/publish/<op_id>.json）。 */
export type PublishReceipt = {
  op_id: string;
  timestamp: string;
  repo_root: string;
  worktree_path: string;
  branch: string;
  expected_head: string | null;
  credential_host: string;
} & PublishOutcome;

/** GET /v1/worktrees/publish/receipts 响应。 */
export interface PublishReceiptListResponse {
  receipts: PublishReceipt[];
}

export const worktreesApi = {
  /** 受信发布：推送 worktree 到 origin 目标分支，返回收据。 */
  publish: (request: PublishRequest) => api.post<PublishReceipt>("/v1/worktrees/publish", request),

  /** 查询某 worktree 所属仓库的发布收据（按时间倒序）。 */
  receipts: (worktreePath: string) =>
    api.get<PublishReceiptListResponse>(
      `/v1/worktrees/publish/receipts?worktree_path=${encodeURIComponent(worktreePath)}`,
    ),
};
