// Git 审查（Review）API。
// 对接 ava-server 的 /v1/git/* 端点，供 Canvas 审查标签使用。

import { api } from "./client";

/** 状态条目（`git status --porcelain` 解析结果）。 */
export interface GitChange {
  /** 原始两位状态码，如 ` M`、`??`、`AM`。 */
  status: string;
  /** 暂存区状态字符。 */
  index: string;
  /** 工作区状态字符。 */
  worktree: string;
  path: string;
}

/** GET /v1/git/status 响应。 */
export interface GitStatusResponse {
  branch: string;
  isRepo: boolean;
  changes: GitChange[];
}

/** GET /v1/git/diff 响应。 */
export interface GitDiffResponse {
  unstaged: string;
  staged: string;
}

/** 提交记录。 */
export interface GitCommit {
  hash: string;
  author: string;
  date: string;
  subject: string;
}

/** GET /v1/git/log 响应。 */
export interface GitLogResponse {
  commits: GitCommit[];
}

export const gitApi = {
  /** 工作区 git 状态。 */
  status: (workspacePath = "") => api.get<GitStatusResponse>(`/v1/git/status?workspace_path=${encodeURIComponent(workspacePath)}`),

  /** 工作区差异。 */
  diff: (workspacePath = "") => api.get<GitDiffResponse>(`/v1/git/diff?workspace_path=${encodeURIComponent(workspacePath)}`),

  /** 最近提交。 */
  log: (workspacePath = "", limit = 20) =>
    api.get<GitLogResponse>(`/v1/git/log?workspace_path=${encodeURIComponent(workspacePath)}&limit=${limit}`),
};
