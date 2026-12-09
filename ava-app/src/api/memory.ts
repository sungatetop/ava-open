// 记忆（Memory）API。
// 对接 ava-server 的 /v1/memory* 端点；scope 区分项目级（当前工作区）与
// 系统级（全局目录、跨工作区共享），缺省 project 与旧行为一致。

import { api } from "./client";

/** 记忆存储范围：项目级（per-workspace）/ 系统级（跨工作区共享）。 */
export type MemoryScope = "project" | "system";

/** 记忆四型封闭分类（与后端 MemoryType 对齐）。 */
export type MemoryType = "user" | "feedback" | "project" | "reference";

/** 记忆头（列表项；不含正文）。 */
export interface MemoryHeaderDto {
  filename: string;
  description: string;
  memory_type: MemoryType | null;
}

/** 记忆完整内容（查看/编辑）。 */
export interface MemoryFileDto {
  filename: string;
  name: string;
  description: string;
  memory_type: MemoryType | null;
  body: string;
}

/** GET /v1/memory 响应。 */
export interface MemoryListResponse {
  memories: MemoryHeaderDto[];
  scope: MemoryScope;
}

/** GET /v1/memory/status 响应：当前用户记忆提取流水最近一次状态投影（UX 评审 P1-4）。 */
export interface MemoryStatusDto {
  /** idle=从未运行 / running=提取中 / ok=最近一次成功 / failed=最近一次失败 / no_model=未配置对话模型。 */
  state: "idle" | "running" | "ok" | "failed" | "no_model";
  detail: string | null;
  updated_at_ms: number;
}

export const memoryApi = {
  /** 记忆提取状态（uid 维度；无记录回 idle）。 */
  status: () => api.get<MemoryStatusDto>("/v1/memory/status"),

  /** 列出记忆索引（scope=system 为系统级全局库）。 */
  list: (scope: MemoryScope) =>
    api.get<MemoryListResponse>(`/v1/memory?scope=${scope}`),

  /** 读取一条记忆正文。 */
  read: (filename: string, scope: MemoryScope) =>
    api.get<MemoryFileDto>(
      `/v1/memory/${encodeURIComponent(filename)}?scope=${scope}`,
    ),

  /** 保存一条记忆（name 派生文件名，type 在创建后固定）。 */
  save: (input: {
    name: string;
    type: MemoryType;
    description: string;
    body: string;
    scope: MemoryScope;
  }) => api.post<{ ok: boolean; scope: MemoryScope }>("/v1/memory", input),

  /** 部分更新一条记忆（description/body 覆盖；type/name 不可改）。 */
  update: (
    filename: string,
    scope: MemoryScope,
    input: { description?: string; body?: string },
  ) =>
    api.put<{ ok: boolean; scope: MemoryScope }>(
      `/v1/memory/${encodeURIComponent(filename)}?scope=${scope}`,
      input,
    ),

  /** 删除一条记忆。 */
  remove: (filename: string, scope: MemoryScope) =>
    api.delete<{ ok: boolean; scope: MemoryScope }>(
      `/v1/memory/${encodeURIComponent(filename)}?scope=${scope}`,
    ),
};
