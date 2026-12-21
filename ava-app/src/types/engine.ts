// 会话事件契约：镜像 Rust 侧 `ava-server::session_run::event::SessionEvent`
// （snake_case type 契约）。见 ava/crates/ava-server/src/session_run/event.rs
// （会话事件广播唯一契约权威）。
//
// 与 Rust 侧同为**单一 flat 联合**（E2/E4 事件统一）：WS 帧 `JSON.parse` 后
// 直接按本类型收窄消费，全程无中间转换层（`events.ts` → `chatEventApplier.ts`）。
// 增删事件须两侧同步；wire 形状由 Rust 侧 `event_tests.rs` 快照锁定。

import type { MessageDto } from "../api/sessions";
import type { PresentedFileRef } from "./deliverables";
import type { ProjectionKey } from "./projection";

/** 审批目标（镜像 ava_harness::tools::ApprovalSubject）。 */
export interface ApprovalSubject {
  /** 目标类型：app（可识别应用）/ system_input（系统级键鼠）/ unknown_app（身份不可解析） */
  kind: "app" | "system_input" | "unknown_app";
  /** 展示名：应用名（`app_id`）或「系统级键鼠」等固定文案 */
  label: string;
  app_id?: string | null;
  exe_path?: string | null;
}

/** 权限请求载荷（镜像 ava_tools::PermissionRequest）。 */
export interface PermissionRequest {
  tool_name: string;
  arguments: Record<string, unknown>;
  reason: string;
  tool_call_id?: string | null;
  /** 发起方标识（M9 子代理桥 / 阶段 6 A2A）：子代理审批桥填 `subagent:{agent_id}`；A2A 调用方轮次填 `name(instance_id)` 身份摘要；主会话为空。 */
  source_agent_id?: string | null;
  /** 审批目标（ADR-018）：驱动卡片按目标类型渲染授权选项；非 CUA 工具缺省为空。 */
  subject?: ApprovalSubject | null;
  /** AI 审核建议默认项（ADR-019 D2）：approve / deny；未启用或审核未完成时为空。 */
  suggest?: "approve" | "deny" | null;
}

/** 审批决策（镜像 ava_engine::ApprovalDecision）。`always_app` / `session_app` 仅用于 CUA 审批卡；
 *  `session_capability` 授予会话级能力（系统键鼠 / 未识别目标），随附 `capability` 值。 */
export type ApprovalDecision =
  | "once"
  | "always_tool"
  | "always_command"
  | "always_app"
  | "session_app"
  | "session_capability"
  | "deny";

/** 上下文占用快照（镜像 ava_engine::event::ContextUsage，随 run_end / usage_updated / compaction_end 下发）。 */
export interface ContextUsage {
  used_tokens: number;
  max_tokens: number;
  used_percent: number;
}

/** 模型用量快照（镜像 ava-server `UsageSnapshot`，`step_end` / `usage_updated` / `run_end` 同构，ADR-016）。
 *  `input_tokens` 为未命中缓存的新鲜输入；`cache_read_tokens` / `cache_write_tokens` 为提示缓存读/写分项；
 *  `cached_tokens` 恒等于两者之和（保留给既有消费方）。缓存命中率由前端按
 *  `cache_read / (input + cache_read + cache_write)` 派生，后端不下发比率。 */
export interface TokenUsage {
  input_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_usd: number;
}

/** 单项上下文注入（镜像 ava_engine::event::ContextEntry）。 */
export interface ContextEntry {
  /** 注入类别：system_section | meta_context | memory_recall | hook_context | tool_pool */
  kind: string;
  /** 来源：分节名 / meta 来源标签 / 钩子事件名 / "memory" / "tool_pool" */
  source: string;
  /** 展示描述（分节标题、命中记忆文件列表等） */
  detail: string;
  /** 注入字符数（可估算 token） */
  chars: number;
}

/** 会话事件（tag = "type"），与 Rust 侧单一 flat 枚举逐变体一致。 */
export type EngineEvent =
  | { type: "turn_start"; uuid?: string; input: string; run_id?: string; source?: string }
  | { type: "assistant_delta"; text: string }
  | { type: "reasoning_delta"; text: string }
  /** 工具参数流式生成开始（live-only）：LLM 正在生成 tool_use 参数（WriteFile 大文件等场景可持续数十秒），先于 tool_start（执行期）发射。 */
  | { type: "tool_call_start"; call_id: string; name: string }
  /** 工具参数流式生成增量（live-only）：delta 为本条 partial JSON 原样增量，chars 为该调用累计字符数。 */
  | { type: "tool_call_delta"; call_id: string; delta: string; chars: number }
  /** 投影消息（单一投影）：终态 item 落盘即经与 reload 同源的映射投影下发，按 uuid upsert。 */
  | { type: "message_upserted"; message: MessageDto }
  /** 投影快照（WS 订阅即发 / 断线重连对齐）：全量形态（cursor/has_more 缺省，
   *  整体替换语义，Canvas 内嵌聊天兼容路径）或尾窗快照（演进 B，WS 升级带
   *  window 参数：cursor = 窗口最旧消息 uuid、has_more = 游标方向仍有更早轮次，
   *  对齐 dsh follow 快照，消除长会话全量投影传输）；前端按 cursor 在既有列表
   *  定位切窗合并，分页态以随发字段为权威。 */
  | { type: "messages_state"; messages: MessageDto[]; cursor?: string; has_more?: boolean }
  /** 投影基线（Phase 3，WS 订阅即发）：各投影整体值 + 水位，断线重连以 baseline
   *  整体恢复 pill 读数；此后仅接受 as_of_seq 更大的 projection_delta（缓冲窗口
   *  陈旧 delta 按水位丢弃防回退）。镜像 ProjectionSnapshot（types/projection.ts）。 */
  | { type: "projection_baseline"; as_of_seq: number; values: Partial<Record<ProjectionKey, unknown>> }
  /** 投影增量（Phase 3，live-only）：单键 whole-value 变更 + 水位；视图未变不推送
   *  （后端发布抑制）。镜像 ProjectionDelta（types/projection.ts）。 */
  | { type: "projection_delta"; key: ProjectionKey; as_of_seq: number; value: unknown }
  | { type: "assistant_message"; uuid?: string; text: string; tool_calls: string[] }
  | { type: "permission_required"; request: PermissionRequest }
  /** Auto 档需审批调用的 AI 审核结果（live-only，ADR-020 闸门语义）：
   *  decision = allow（闸门静默放行，不弹卡）/ deny（弹卡建议拒绝，审核意见并入
   *  审批卡理由）/ failed（审核失败/超时弹卡转人工，reason 为失败原因）；
   *  risk = low / medium / high（failed 时为 null）。 */
  | { type: "approval_auto_reviewed"; tool_call_id: string; tool_name: string; decision: "allow" | "deny" | "failed"; risk?: string | null; reason: string; latency_ms: number }
  | { type: "directory_requested"; reason: string; path: string; writable: boolean }
  | { type: "question_requested"; message: string; schema: Record<string, unknown>; tool_call_id: string }
  | { type: "plan_proposed"; plan: string }
  /** 审批/提问/目录/计划卡终态（live-only）：卡片唯一收口信号（无超时审批设计——
   *  事件即生命周期）。kind = approval/question/directory/plan；key = tool_call_id /
   *  path / plan 文本；outcome 见各卡语义（approved|denied|cancelled /
   *  answered|cancelled / granted|denied|cancelled / approved|keep_planning|dismissed|cancelled）。
   *  发射点：人工回填（真实结果）、回合取消清扫（cancelled）、RunEnd 兜底（cancelled）。 */
  | { type: "approval_resolved"; kind: string; key: string; outcome: string }
  /** 工具开始执行：call_id 供 start/end 精确配对（旧事件流可能缺失），turn/step 为轮内步坐标。 */
  | { type: "tool_start"; turn: number; step: number; call_id?: string; name: string; args: Record<string, unknown> }
  /** 工具执行进度（live-only）：partial 为工具侧增量输出文本。 */
  | { type: "tool_progress"; call_id: string; partial: string }
  /** 工具执行结束：is_error 区分成败（denied 形态 = is_error + reason 携带拒绝原因、result 为 null）；uuid 与 tool_result item 同源。 */
  | { type: "tool_end"; turn: number; step: number; call_id?: string; name: string; is_error: boolean; reason?: string | null; result?: string | null; uuid?: string }
  /** 一步结束（一次 LLM 调用计一步，finally 语义——错误/取消步同样发射；usage 为本步 assistant 用量）。 */
  | { type: "step_end"; turn: number; step: number; usage: TokenUsage }
  | { type: "usage_updated"; usage: TokenUsage; context?: ContextUsage | null }
  /** 单轮收口（每 turn 一次轻载荷）：reason 为本 turn 收口原因；run 级终态由 run_end 权威携带（一帧说清）。 */
  | { type: "turn_end"; turn: number; reason: "completed" | "aborted" | "error" | "limit_reached" }
  /** run 终态单帧（对齐 cc result）：outcome = completed / interrupted / model_error / max_turns_exceeded；
   *  errors 仅 model_error 携带模型错误详情；iterations 为完成 turn 数（对齐 cc num_turns）；uuid 与 result item 同源。 */
  | { type: "run_end"; run_id?: string; outcome: "completed" | "interrupted" | "model_error" | "max_turns_exceeded"; reason?: "completed" | "aborted" | "error" | "limit_reached"; iterations: number; usage: TokenUsage; context?: ContextUsage | null; errors?: string[]; uuid?: string }
  /** steering 插话已入队待注入（server 层广播，live-only）。 */
  | { type: "input_queued"; id: string; text: string }
  /** steering 插话已注入下一轮上下文并落盘（引擎 drain 时发射，live-only）。uuid = steering user 条目血缘 id（RFC A-7 R2）。 */
  | { type: "input_injected"; uuid?: string; id: string; text: string }
  /** 待注入插话被取消（编辑/删除前广播，live-only）。 */
  | { type: "input_queued_cancelled"; id: string }
  /** 待注入插话文本已更新（编辑后广播，live-only）。 */
  | { type: "input_queued_updated"; id: string; text: string }
  | { type: "todo_updated"; todos: unknown[] }
  | { type: "task_created"; task_id: string; kind: string }
  /** 后台任务终态（2/3 态合并——task_completed/task_failed 退役）：outcome = completed / failed，error 仅 failed 携带。 */
  | { type: "task_end"; task_id: string; outcome: "completed" | "failed"; error?: string | null }
  | { type: "subagent_started"; label: string }
  | { type: "subagent_progress"; label: string; agent_id: string; thought: string; thought_thinking?: string | null; last_tool: string | null; last_tool_args: Record<string, unknown> | null; last_tool_status: string | null; last_tool_result: string | null; tool_count: number; tokens: number }
  | { type: "subagent_done"; label: string; result: string; agent_id?: string | null }
  /** 压缩开始（bracket 开，§6.5）：source = auto / manual / reactive。 */
  | { type: "compaction_start"; source: string }
  /** 压缩摘要（update 态，位于 start…end 之间）：text 为摘要全文（分隔线内容）；
   *  uuid 与 compacted notice 落盘同源（live 分隔线 / 重读投影对键）。零缩减终态与失败/取消无本事件。 */
  | { type: "compaction_summary"; text: string; messages_summarized: number; pre_tokens: number; post_tokens: number; uuid?: string }
  /** 工具结果裁剪（确定性段首次产出，live-only）：count 条 · tokens_saved 账面差价。 */
  | { type: "compaction_prune"; count: number; tokens_saved: number }
  /** 压缩终态（bracket 闭，2/3 态）：outcome = completed / failed / cancelled；reason 仅 failed 携带；
   *  失败/取消时 pre/post/计数为零值占位。 */
  | { type: "compaction_end"; outcome: "completed" | "failed" | "cancelled"; reason?: string | null; pre_compact_tokens: number; post_compact_tokens: number; messages_summarized: number; context?: ContextUsage | null; uuid?: string }
  /** 系统通知（落盘族；uuid = notice 条目血缘 id，RFC A-7 R2，旧边车可能缺失）。
   *  usage：可选占用快照（整窗切换已不再广播 notice，字段保留为通用契约）。 */
  | { type: "notice"; uuid?: string; kind: string; text: string; usage?: ContextUsage | null }
  /** 会话已被删除（server 删除前向其订阅端广播，观看端收边：toast + 列表移除/跳转）。 */
  | { type: "tombstone"; message: string }
  | { type: "turn_context"; entries: ContextEntry[] }
  /** 模型请求瞬时错误自动重试（live-only 不落盘，attempt 为即将进行的重试序号，1 起）。 */
  | { type: "provider_retrying"; attempt: number; max_retries: number; delay_ms: number; reason: string }
  /** 钩子聚合执行完成（live-only 不落盘；零命中不发射）。 */
  | { type: "hook_executed"; hook_event: string; matcher: string | null; hook_count: number; blocked: boolean; permission: string | null; error_count: number; context_count: number; duration_ms: number }
  /** 本轮改动文件就绪（live-only 不落盘；log-only 语义，重启后无历史卡片）。 */
  | { type: "workspace_changes"; turn_uuid: string; seq: number }
  /** 本轮交付文件宣告（live-only 不落盘；Present 工具成功后广播，坐标不复制内容）。 */
  | { type: "deliverables_presented"; turn_uuid: string; files: PresentedFileRef[] };

/** 审批回填请求（Webview → ava-server WsApprover）。 */
export interface ApprovalReply {
  session_id: string;
  decision: ApprovalDecision;
  /** 引擎生成的 tool_call_id，用于匹配后端待审批项 */
  tool_call_id?: string;
  /** 提问/计划/目录授权的回填内容 */
  answer?: string;
  granted?: boolean;
  /** plan_proposed 回填：计划文本（引擎以 plan 为键等待，走 /v1/plan/reply） */
  plan?: string;
  /** plan_proposed 批准后执行模式：interactive（逐步询问）/ auto（全权执行） */
  mode?: "interactive" | "auto";
  /** plan_proposed 拒绝时的用户反馈（供模型修订计划） */
  feedback?: string;
  /** plan_proposed 三分支裁决（对齐 onion PlanVerdict）：approve 批准并执行；keep_planning 保持计划模式携反馈修订；dismissed 用户关闭评审 */
  verdict?: "approve" | "keep_planning" | "dismissed";
  /** `session_capability` 决策授予的会话能力（ADR-018 D6）：system_input / unknown_app */
  capability?: "system_input" | "unknown_app";
}

/** 提问回答请求（Webview → ava-server /v1/questions/answer），与审批线完全分离。 */
export interface QuestionAnswerReply {
  session_id: string;
  /** 引擎生成的 tool_call_id，用于匹配后端待提问项 */
  tool_call_id: string;
  /** 用户回答内容（JSON 字符串，含所有表单字段值） */
  answer: string;
}

/** 表单字段类型（对齐 Qbot schema）。 */
export type QuestionFieldType =
  | "text"
  | "number"
  | "email"
  | "password"
  | "textarea"
  | "select"
  | "radio"
  | "checkbox"
  | "static-text"
  | "file"
  | "file-upload";

/** 单个表单字段（对齐 Qbot schema fields[]）。 */
export interface QuestionField {
  name: string;
  label?: string;
  type?: QuestionFieldType;
  required?: boolean;
  placeholder?: string;
  /** select/radio 的选项 */
  options?: Array<{ label?: string; value?: string } | string>;
  /** static-text 的只读内容 */
  value?: string;
  default?: unknown;
  description?: string;
  /** 是否多选（checkbox/file-upload） */
  multiple?: boolean;
  /** file-upload 的接受格式 */
  accept?: string;
  /** 嵌套子字段（layout/card/form 结构） */
  children?: QuestionField[];
}

/** 结构化提问 schema（对齐 Qbot：{type:'form', title, description, submit_label, fields[]}）。 */
export interface QuestionSchema {
  type?: string;
  title?: string;
  description?: string;
  submit_label?: string;
  fields?: QuestionField[];
}
