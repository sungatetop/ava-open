import { api } from "./client";
import type { ReasoningEffort } from "./models";
import type { AgentDef } from "../types/agent";
import type { Attachment, TodoItem } from "../types/chat";
import type { MentionData } from "../utils/mentionConstants";
import type { ApprovalTier, SessionRuleSet, WorkflowState } from "../types/config";
import type { ContextUsage, EngineEvent } from "../types/engine";

/** 会话信息（对齐后端 GET /v1/sessions 返回的 SessionInfo）。 */
export interface SessionDto {
  id: string;
  title: string;
  workspace_id: string;
  workspace_path: string;
  session_type: string;
  updated_at: string;
  /** 会话绑定的广场智能体 agent_type（缺省 = 默认主智能体 Ava，后端 None 不序列化）。 */
  agent_type?: string;
  /** 会话内模型选择 `{provider}:{model_id}`（缺省 = 跟随全局默认，后端 None 不序列化）。 */
  model_selection?: string;
  /** 归档时间（毫秒时间戳字符串；缺省 = 未归档，后端 None 不序列化）。 */
  archived_at?: string;
}

/** 会话消息（对齐后端 GET /v1/sessions/{id}/messages 返回的 MessageDto）。 */
export interface MessageDto {
  id: string;
  role: string;
  content: string;
  timestamp: string;
  session_id: string;
  tool_name?: string;
  tool_status?: string;
  /** 工具调用 id（ToolResult 块的 tool_use_id，与 live 事件 call_id 同源；upsert 合并按其复用运行行） */
  tool_call_id?: string;
  model?: string;
  thinking?: string;
  /** 工具调用参数（从 transcript 的 ToolUse 块还原，用于历史回读展示文件名等） */
  tool_args?: Record<string, unknown>;
  subagent?: {
    agent_id: string;
    label: string;
    result: string;
    /** sidechain 完整消息流：与主会话同构的 MessageDto[]（后端复用 item_to_message 映射） */
    history?: MessageDto[];
  };
  /** 系统通知（上下文压缩等），对齐 openworker 的 `notice` item */
  notice?: { kind?: string; text: string };
  /** 本回合应答智能体显示名（仅 user 消息携带，后端落盘时定格；None 不序列化） */
  agent_name?: string;
  /** 重新生成分支版本元数据（后端按血缘分叉计算，分叉版本的消息携带） */
  branch?: { index: number; count: number; root: string };
  /** 发送者显示名（群聊/团队场景归属；主会话 None 不序列化） */
  sender?: string;
  /** 团队成员轮次（团队消息携带，与实时事件 turn 同源；主会话 None 不序列化） */
  team_turn?: number;
  /** goal 自动续跑轮次号（`TranscriptSource::Goal.round`；None 不序列化） */
  goal_round?: number;
  /** 用户消息携带的附件（图片/文件），用于历史回读展示 */
  attachments?: { id: string; name: string; path?: string; type: string }[];
  /** 工具结果携带的图片（data URL，结构化落盘自 ToolResult.images），历史回读渲染缩略块 */
  images?: string[];
}

/** 会话消息分页结果（带 limit 请求时后端返回对象形状；无 limit 为裸数组）。 */
export interface MessagePageDto {
  messages: MessageDto[];
  /** 游标方向（更旧）是否仍有未加载消息。 */
  has_more: boolean;
}

export const sessionsApi = {
  /** 未归档会话列表（归档会话经 `archived()` 单独拉取）。 */
  list: () => api.get<SessionDto[]>("/v1/sessions"),
  /** 已归档会话列表（设置页「历史归档」数据源，按归档时间倒序）。 */
  archived: () => api.get<SessionDto[]>("/v1/sessions/archived"),
  /** 发现 butler 常驻会话（该类型被主列表排除，悬浮窗专属端点；未装配 id=null）。
   *  `activation_error` 为最近一次装配失败原因（UX 评审 P0-1：未配置模型 / 装配故障
   *  在前端差异化展示，替代不分原因的「稍后自动重试」）。 */
  butlerSession: () =>
    api.get<{ id: string | null; activation_error?: string | null }>("/v1/butler/session"),
  create: (workspacePath?: string) =>
    api.post<SessionDto>("/v1/sessions", { workspace_path: workspacePath }),
  get: (id: string) => api.get<SessionDto>(`/v1/sessions/${id}`),
  /** 归档会话：只写标记，数据完整保留，可经 `unarchive` 原位恢复。 */
  archive: (id: string) => api.post<SessionDto>(`/v1/sessions/${id}/archive`, {}),
  /** 取消归档：会话回到主列表原位置。 */
  unarchive: (id: string) => api.post<SessionDto>(`/v1/sessions/${id}/unarchive`, {}),
  /** 彻底删除会话（**仅限已归档会话**；未归档返回 409）。 */
  delete: (id: string) => api.delete<void>(`/v1/sessions/${id}`),
  rename: (id: string, title: string) => api.patch<SessionDto>(`/v1/sessions/${id}`, { title }),
  messages: (id: string) => api.get<MessageDto[]>(`/v1/sessions/${id}/messages`),
  /** 会话消息游标分页（`before` = 已加载最旧消息 id，缺省收最新一页；升序返回）。 */
  messagesPage: (id: string, options: { limit: number; before?: string }) => {
    const query = new URLSearchParams({ limit: String(options.limit) });
    if (options.before) query.set("before", options.before);
    return api.get<MessagePageDto>(`/v1/sessions/${id}/messages?${query}`);
  },
  /** 运行中会话清单（回合进行中 / 手动压缩中）：刷新与切会话时拉取，恢复 isLoading 运行态。
   * `session_phases`（id → turn|compacting）标记占用来源，压缩中不恢复 isLoading（§9-2 自愈）。 */
  running: () =>
    api.get<{ session_ids: string[]; session_phases?: Record<string, string> }>("/v1/sessions/running"),
  /** 会话未决审批/提问事件：刷新与切会话时拉取，回填 ApprovalCard / QuestionPopover（引擎重启后为空数组）。 */
  getApprovals: (id: string) => api.get<{ events: EngineEvent[] }>(`/v1/sessions/${id}/approvals`),
  /** 会话未消费的排队/插话条目（B-3 队列恢复）：刷新与切会话时拉取，重建 QueueDock。
   * 后端句柄未装载时按 journal 重放重建，故刷新后仍能看到排队项。 */
  getQueue: (id: string) =>
    api.get<{ entries: { id: string; channel: "steering" | "follow_up"; text: string }[] }>(
      `/v1/sessions/${id}/queue`,
    ),
  /** 会话待办快照（会话恢复时拉取，运行期由 todo_updated 事件增量刷新）。 */
  getTodos: (id: string) => api.get<{ todos: TodoItem[] }>(`/v1/sessions/${id}/todos`),
  /** 最近一次落盘的上下文占用快照（会话恢复时拉取，恢复输入区占比 pill；null = 新会话/旧数据）。 */
  getContextUsage: (id: string) =>
    api.get<{ context_usage: ContextUsage | null }>(`/v1/sessions/${id}/context-usage`),
  send: (
    id: string,
    text: string,
    options?: {
      model?: string;
      directive?: string;
      mentions?: MentionData[];
      attachments?: Attachment[];
      /** 会话级思考强度覆盖（输入区档位）；缺省 = 跟随模型 caps 配置。 */
      reasoningEffort?: ReasoningEffort;
      /** 提交模式（对齐 dsh durable inbox）：`steer` 插话（缺省，下一轮模型调用前注入）
       * / `queue` 排队（run 结束停止判定处消费续跑）。空闲时两者等价。 */
      mode?: "steer" | "queue";
      /** 强推发送：忙碌时后端取消当前回合，本输入暂存待 run 收尾后立即拉起新回合
       * 消费（响应 forced=true）；空闲时等同普通发送。 */
      force?: boolean;
    },
  ) =>
    api.post<{ ok: boolean; queued?: boolean; forced?: boolean; item_id?: string }>(
      `/v1/sessions/${id}/send`,
      {
        text,
        model: options?.model,
        reasoning_effort: options?.reasoningEffort,
        directive: options?.directive,
        mentions: options?.mentions,
        mode: options?.mode,
        force: options?.force,
        attachments: options?.attachments?.map((a) => ({
          name: a.name,
          // 仅接受本地文件路径（后端 build_user_input 需读文件）；url 为展示用
          // objectURL/data URL，禁止落入 path 字段（R#11）。附件一律先经
          // /v1/uploads 落盘（MessageInput.handlePickAttachments），path 恒存在。
          path: a.path || "",
          type: a.mimeType || a.type || "application/octet-stream",
        })),
      },
    ),
  interrupt: (id: string) => api.post<void>(`/v1/sessions/${id}/interrupt`),
  /** 取消一条待注入插话（409 = 已注入/不存在，不可取消）。 */
  cancelSteering: (id: string, itemId: string) =>
    api.delete<void>(`/v1/sessions/${id}/steering/${itemId}`),
  /** 编辑一条待注入插话文本（409 = 已注入/不存在，不可编辑）。 */
  updateSteering: (id: string, itemId: string, text: string) =>
    api.patch<void>(`/v1/sessions/${id}/steering/${itemId}`, { text }),
  /** 提升排队消息为插话（queue → steer 通道，下一轮模型调用前注入；409 = 已注入/不在队列）。 */
  promoteSteering: (id: string, itemId: string) =>
    api.post<void>(`/v1/sessions/${id}/steering/${itemId}/promote`),
  /** 手动压缩会话上下文（对齐 claude-code /compact）；过程事件经 WS 推送。 */
  compact: (id: string) => api.post<void>(`/v1/sessions/${id}/compact`),
  /** 重试末轮（仅可重试错误回合；对齐 dsh manual continuation：不新增提问，回拨上下文后
   *  续跑）；model/effort 传当前选择（缺省回退会话/模型默认）。 */
  retry: (id: string, model?: string, reasoningEffort?: ReasoningEffort) =>
    api.post<void>(`/v1/sessions/${id}/retry`, model || reasoningEffort ? { model, reasoning_effort: reasoningEffort } : undefined),
  /** 从指定消息创建分支会话（独立新会话，复制截至该消息的历史）。
   * `messageId` 为消息 id（transcript item uuid）；返回新建会话信息。 */
  fork: (id: string, messageId: string, title?: string) =>
    api.post<SessionDto>(`/v1/sessions/${id}/fork`, { message_id: messageId, title }),
  /** 查询会话审批档位（manual / auto / full / custom）。 */
  getApprovalTier: (id: string) =>
    api.get<{ sessionId: string; tier: ApprovalTier }>(`/v1/sessions/${id}/approval-tier`),
  /** 切换会话审批档位（不影响工作流状态轴）。 */
  setApprovalTier: (id: string, tier: ApprovalTier) =>
    api.post<{ ok: boolean; sessionId: string; tier: string }>(
      `/v1/sessions/${id}/approval-tier`,
      { tier },
    ),
  /** 查询会话工作流状态（plan 态附带你 planFile）。 */
  getWorkflowState: (id: string) =>
    api.get<{ sessionId: string; workflow: WorkflowState; planFile?: string | null }>(
      `/v1/sessions/${id}/workflow-state`,
    ),
  /** 切换会话工作流状态（不影响审批档位轴）。 */
  setWorkflowState: (id: string, workflow: WorkflowState) =>
    api.post<{ ok: boolean; sessionId: string; workflow: string }>(
      `/v1/sessions/${id}/workflow-state`,
      { workflow },
    ),
  /** 查询会话计划文件（G3 计划文件机制）。 */
  getPlanFile: (id: string) =>
    api.get<{ path: string; absolutePath: string | null; exists: boolean; content: string }>(
      `/v1/sessions/${id}/plan-file`,
    ),
  /** 查询会话自定义审批规则。 */
  getPermissionRules: (id: string) =>
    api.get<SessionRuleSet>(`/v1/sessions/${id}/permission-rules`),
  /** 更新会话自定义审批规则（按工作空间落盘）。 */
  setPermissionRules: (id: string, rules: SessionRuleSet) =>
    api.post<{ ok: boolean; sessionId: string }>(`/v1/sessions/${id}/permission-rules`, rules),
  /** 查询会话当前绑定的智能体（切换器回显；`agent: null` = 主智能体）。 */
  getAgent: (id: string) =>
    api.get<{ sessionId: string; agent: AgentDef | null; isMain: boolean }>(
      `/v1/sessions/${id}/agent`,
    ),
  /** 切换会话主线程智能体（会话级持久化；`agentType: null` = 切回主智能体）。 */
  setAgent: (id: string, agentType: string | null) =>
    api.post<{ ok: boolean; agent: AgentDef | null; isMain: boolean }>(`/v1/sessions/${id}/agent`, {
      agent_type: agentType,
    }),
  /** 设置会话内模型选择（会话级持久化，P1-h；空串清除 = 跟随全局默认）。 */
  setModelSelection: (id: string, model: string) =>
    api.put<{ ok: boolean; modelSelection: string | null }>(`/v1/sessions/${id}/model-selection`, {
      model,
    }),
};
