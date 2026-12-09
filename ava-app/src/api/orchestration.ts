// 智能体编排 API —— 对接后端 /v1/orchestration 端点。
// 后端 DTO 与前端类型契约一致（types/orchestration.ts 镜像 ava-server::orchestration::model），
// 无需字段映射；仅允许经 client.ts 的 api 对象发请求（项目规范 6.3）。

import { api, getBlob } from "./client";
import type {
  NodeTypeMetadataEntry,
  OrchestrationGraph,
  OrchestrationSession,
  PublishedSnapshot,
  PublishInfo,
  RunDetail,
  RunInputs,
  RunState,
  RunSummary,
  SessionSummary,
  VersionSummary,
} from "../types/orchestration";

export const orchestrationApi = {
  /** 编排会话列表（当前激活工作区）。 */
  list: () => api.get<SessionSummary[]>("/v1/orchestration/sessions"),

  /** 已发布编排列表（当前激活工作区；调用面板/发现用）。 */
  listPublished: () => api.get<SessionSummary[]>("/v1/orchestration/published"),

  /** 创建编排会话（默认 Start/End 骨架图；description 为可选用途描述）。 */
  create: (name?: string, description?: string) =>
    api.post<OrchestrationSession>(
      "/v1/orchestration/sessions",
      name || description ? { ...(name ? { name } : {}), ...(description ? { description } : {}) } : undefined,
    ),

  /** 编排会话全量（图 + 节点状态/结果）。 */
  get: (id: string) =>
    api.get<OrchestrationSession>(`/v1/orchestration/sessions/${encodeURIComponent(id)}`),

  /** 更新元信息（名称/描述，至少一项；description 传空串清除）。 */
  rename: (id: string, name?: string, description?: string) =>
    api.patch<OrchestrationSession>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}`,
      {
        ...(name !== undefined ? { name } : {}),
        ...(description !== undefined ? { description } : {}),
      },
    ),

  /** 删除（含独立工作空间；运行中先取消）。 */
  remove: (id: string) =>
    api.delete<{ ok: boolean }>(`/v1/orchestration/sessions/${encodeURIComponent(id)}`),

  /** 导出编排 DSL（YAML Blob，调用方以会话名命名保存；对齐 Dify App DSL export）。 */
  exportDsl: (id: string) =>
    getBlob(`/v1/orchestration/sessions/${encodeURIComponent(id)}/export`),

  /** 导入 DSL 文本创建新编排（kind/版本/图校验在后端执行，失败抛 400 文案）。 */
  importDsl: (content: string, name?: string) =>
    api.post<OrchestrationSession>("/v1/orchestration/import", {
      content,
      ...(name ? { name } : {}),
    }),

  /** 更新编排图（唯一性/引用/环校验在后端执行）。 */
  updateGraph: (id: string, graph: OrchestrationGraph) =>
    api.put<OrchestrationSession>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/graph`,
      graph,
    ),

  /** 运行整图（后台执行，进度走 WS）；inputs 为运行入参（text 字符串 /
   *  image 本地路径或路径数组），经 Start 节点变量声明校验。 */
  run: (id: string, forceRerun = false, inputs?: RunInputs) =>
    api.post<{ ok: boolean }>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/run`, {
      force_rerun: forceRerun,
      ...(inputs ? { inputs } : {}),
    }),

  /** 增量执行到指定节点（跳过已完成缓存）。 */
  runToNode: (id: string, targetNodeId: string) =>
    api.post<{ ok: boolean }>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/run`, {
      target_node_id: targetNodeId,
    }),

  /** 停止运行中的编排。 */
  stop: (id: string) =>
    api.post<{ ok: boolean }>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/stop`),

  /** 发布当前草稿图为不可变版本（返回 PublishInfo，版本号会话内单调 +1）。 */
  publish: (id: string, note?: string) =>
    api.post<PublishInfo>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/publish`,
      note ? { note } : undefined,
    ),

  /** 读取发布信息（未发布返回 null）。 */
  getPublish: (id: string) =>
    api.get<PublishInfo | null>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/publish`),

  /** 调用已发布编排（blocking：运行发布快照图并等待终态，返回 RunState）。 */
  invoke: (id: string, inputs?: RunInputs) =>
    api.post<RunState>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/invoke`,
      inputs ? { inputs } : undefined,
    ),

  /** 运行摘要列表（按开始时间倒序，来自各 run 的 state.json）。 */
  listRuns: (id: string) =>
    api.get<RunSummary[]>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/runs`),

  /** 运行详情（终态运行态 + journal 回放）。 */
  getRun: (id: string, runId: string) =>
    api.get<RunDetail>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/runs/${encodeURIComponent(runId)}`,
    ),

  /** 版本历史列表（version 倒序，每次发布一份不可变快照，保留最近 20 版）。 */
  listVersions: (id: string) =>
    api.get<VersionSummary[]>(`/v1/orchestration/sessions/${encodeURIComponent(id)}/versions`),

  /** 读取指定版本快照（含图，只读查看）。 */
  getVersion: (id: string, version: number) =>
    api.get<PublishedSnapshot>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/versions/${version}`,
    ),

  /** 回滚：将历史版本图写回草稿（published 指针不动，需重新发布才改变调用行为）。 */
  rollbackVersion: (id: string, version: number) =>
    api.post<{ ok: boolean; version: number }>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/versions/${version}/rollback`,
    ),

  /** 清空节点会话（移除节点聊天缓存与底层会话，下轮运行重开上下文）。 */
  clearNodeChat: (id: string, nodeId: string) =>
    api.post<{ ok: boolean }>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/nodes/${encodeURIComponent(nodeId)}/clear-chat`,
    ),

  /** 提交 HITL 表单并续跑（required/Select 校验在后端执行，失败返回 400 文案）。 */
  submitHumanInput: (id: string, runId: string, nodeId: string, values: Record<string, unknown>) =>
    api.post<{ ok: boolean }>(
      `/v1/orchestration/sessions/${encodeURIComponent(id)}/runs/${encodeURIComponent(runId)}/human-input`,
      { node_id: nodeId, values },
    ),

  /** 全部节点类型的端口元数据（后端为唯一权威源，前端缓存）。 */
  nodeMetadata: () =>
    api.get<Record<string, NodeTypeMetadataEntry>>("/v1/orchestration/node-metadata"),
};
