// 会话文件变更（workspace changes）API。
// 对接 ava-server 的 /v1/sessions/{id}/changes/* 端点：workspace_changes 事件
// 只发坐标（turn_uuid + seq），摘要与逐文件 diff 在此按需拉取。
// 404 = 记录已淘汰 / server 重启 / 会话删除（live-only 语义），调用方按过期占位处理。

import { api } from "./client";
import type { WorkspaceChangesSummary, WorkspaceFileDiff } from "../types/changes";

export const changesApi = {
  /** 会话全部轮次改动摘要（队首最旧）：重启回灌用——workspace_changes 事件仅
   *  广播不落 transcript，会话加载时凭此登记历史轮次卡片坐标。 */
  list: (sessionId: string) =>
    api.get<WorkspaceChangesSummary[]>(`/v1/sessions/${encodeURIComponent(sessionId)}/changes`),

  /** 一轮 run 的改动摘要。 */
  summary: (sessionId: string, seq: number) =>
    api.get<WorkspaceChangesSummary>(`/v1/sessions/${encodeURIComponent(sessionId)}/changes/${seq}`),

  /** 摘要中第 index 个文件的逐文件 diff（index 与 summary.files 下标对齐）。 */
  fileDiff: (sessionId: string, seq: number, index: number) =>
    api.get<WorkspaceFileDiff>(
      `/v1/sessions/${encodeURIComponent(sessionId)}/changes/${seq}/files/${index}/diff`,
    ),
};
