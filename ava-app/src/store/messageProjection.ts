// 单一投影映射：后端 MessageDto → 前端 Message。
//
// reload（REST /messages 整表）与 live（WS message_upserted / messages_state）
// 共用同一映射——live/reload 同构由构造保证，新增 DTO 字段只改此处。

import type { Message } from "../types/chat";
import type { MessageDto } from "../api/sessions";
import { noticeToMessage } from "./chatEventApplier";
import { getAssetUrl } from "../utils/asset";
import { messageQuestion } from "../utils/questionResult";
import { todoListOf, todoSummary } from "../utils/todoDisplay";
import { parseWorkflowRun } from "./chatEventApplier";

/** 队列 journal notice（queue_journal 五种 subtype，payload-in-text 审计记录）：
 *  仅作重启恢复队列重建的事实源，非用户可见消息——reload/live 投影一律不展示。 */
const QUEUE_JOURNAL_NOTICE_KINDS = new Set([
  "input_queued",
  "input_injected",
  "input_queued_updated",
  "input_queued_cancelled",
  "input_queued_promoted",
]);

/** 审批审计 notice（approval/asked + approval/decided 成对，payload-in-text 审计记录）：
 *  log-only（不进模型上下文、live 不广播），对用户无信息量——审批交互已由
 *  PermissionRequired 审批卡表达，回读一律不展示。 */
const APPROVAL_AUDIT_NOTICE_KINDS = new Set(["approval/asked", "approval/decided"]);

/** 恢复面/观测面审计 notice：payload 为机器消费的整表快照或账本 JSON，
 *  读侧（/todos、窗口恢复种子、meter 反扫）直读 transcript，不经消息投影；
 *  UI 已由 TodoWrite 工具行 / 上下文 pill 表达，回读一律不展示。 */
const AUDIT_NOTICE_KINDS = new Set(["surface_event", "request_context", "todo_write"]);

/** goal 状态机事件流 notice（goal_change，payload 为 GoalState JSON）：goal
 *  持久化的权威载体（last-write-wins），每次计账/轮次迁移都追加——纯机器
 *  消费，UI 已由 GoalBar 表达，回读一律不展示。 */
const GOAL_AUDIT_NOTICE_KINDS = new Set(["goal_change"]);

/** 压缩 bracket 隐藏审计 notice（compaction_start / compaction_end 成对，payload-in-text）：
 *  仅作 fork / 窗口恢复种子按未闭合 bracket 识别历史切分的事实源，UI 已由
 *  压缩分隔线表达（成功 = compacted payload；失败/中止 = 可见的
 *  compact_failed / compaction_cancelled notice，不在本集合内、正常渲染），
 *  live 投影与回读一律不展示。 */
const COMPACT_BRACKET_NOTICE_KINDS = new Set(["compaction_start", "compaction_end"]);

/** 后端 notice 投影是否为不可见审计记录（队列 journal / 审批审计 / 恢复面审计 / goal 状态机 /
 *  压缩 bracket / 后端落盘语义通知）。
 *  new_context：整窗切换 payload（重启边界恢复事实源），对模型而言 NewContext
 *  只是管理自身上下文的工具——UI 表达即工具卡片，payload 不渲染。 */
export function isHiddenNoticeKind(kind: string | undefined): boolean {
  return kind != null && (QUEUE_JOURNAL_NOTICE_KINDS.has(kind) || APPROVAL_AUDIT_NOTICE_KINDS.has(kind) || AUDIT_NOTICE_KINDS.has(kind) || GOAL_AUDIT_NOTICE_KINDS.has(kind) || COMPACT_BRACKET_NOTICE_KINDS.has(kind) || kind === "session_start" || kind === "mode_changed" || kind === "new_context");
}

/** 后端 MessageDto → 前端 Message 列表；不可见审计 notice（见 isHiddenNoticeKind）
 *  不展示——含队列 journal（否则 reload 会把 payload JSON 渲染为气泡）。 */
export function toMessages(dtos: MessageDto[]): Message[] {
  return dtos
    .filter((dto) => !(dto.role === "notice" && isHiddenNoticeKind(dto.notice?.kind)))
    .map(toMessage);
}

/** 解析落盘压缩 payload（PersistedCompaction JSON）的前后 token；非 JSON / 字段缺失返回 undefined。 */
function parseCompactPayload(text: string): { pre: number; post: number; count?: number } | undefined {
  try {
    const p = JSON.parse(text) as {
      pre_tokens?: unknown;
      post_tokens?: unknown;
      messages_summarized?: unknown;
    };
    if (typeof p.pre_tokens === "number" && typeof p.post_tokens === "number") {
      return {
        pre: p.pre_tokens,
        post: p.post_tokens,
        // 折叠条数（对齐 dsh「已压缩 N 条」）：旧 payload 无该字段，缺省不回显。
        count: typeof p.messages_summarized === "number" ? p.messages_summarized : undefined,
      };
    }
  } catch {
    // 旧数据：text 为摘要正文，非 payload JSON。
  }
  return undefined;
}

export function toMessage(dto: MessageDto): Message {
  // 错误通知（引擎落盘的 error notice）→ 与 live 折叠产物同构的 tool 错误行
  // （携带 retriable 标记驱动重试按钮），映射点与 live 共用（noticeToMessage）。
  if (dto.role === "notice" && dto.notice?.kind === "error") {
    return noticeToMessage("error", dto.notice.text, dto.session_id, { id: dto.id, timestamp: dto.timestamp });
  }
  // TodoWrite（R#8）：历史回读与 live 折叠产物同构——content 改写为摘要短语
  //（live 由 todo_updated 用同一 helper 写入）；清单数据以 toolArgs 优先渲染。
  let content = dto.content;
  if (dto.tool_name === "TodoWrite") {
    const todos = todoListOf(dto.tool_args, dto.content);
    if (todos) content = todoSummary(todos);
  }
  return {
    id: dto.id,
    role: dto.role as Message["role"],
    content,
    timestamp: dto.timestamp,
    sessionId: dto.session_id,
    toolName: dto.tool_name,
    toolCallId: dto.tool_call_id,
    toolStatus: dto.tool_status,
    toolArgs: dto.tool_args,
    // AskUserQuestion（R#7）：从结果 JSON 解析提问正文/回答/取消，
    // 与 live tool_end 的回填同源（共用 parseQuestionResult）。
    question: dto.tool_name === "AskUserQuestion" ? messageQuestion(dto.content) : undefined,
    // 工作流启动工具：从结果 JSON 派生 run 引用（历史回读时 WorkflowBranch 仍可渲染）。
    workflow: dto.tool_name === "WorkflowRun" ? parseWorkflowRun(dto.content) : undefined,
    model: dto.model,
    thinking: dto.thinking,
    agentName: dto.agent_name,
    // 团队消息归属（群聊/团队场景）：sender 显示名 + 成员轮次；主会话不携带。
    sender: dto.sender,
    teamTurn: dto.team_turn,
    // goal 续跑轮（后端按 transcript source 派生；live 与历史回读同构）。
    goalRound: dto.goal_round,
    // 重新生成分支版本元数据（历史回读由后端 messages() 按血缘分叉计算）。
    branch: dto.branch,
    subagent: dto.subagent
      ? {
          label: dto.subagent.label,
          agent_id: dto.subagent.agent_id,
          // 团队成员徽标行不带结果正文（后端置空串），归一为 undefined。
          result: dto.subagent.result || undefined,
          // sidechain 历史与主会话同构：递归复用同一映射（嵌套 spawn 亦展开）。
          history: dto.subagent.history?.map(toMessage),
        }
      : undefined,
    notice: dto.notice
      ? {
          ...dto.notice,
          // kind=compacted 历史回读：text 为 PersistedCompaction payload JSON，
          // 解析出前后 token 供分隔线回显（与 live 的 compaction_summary 直带同构，
          // uuid 同源对键）；旧数据 text 为摘要正文，解析失败回退纯文案。
          compact:
            dto.notice.kind === "compacted" ? parseCompactPayload(dto.notice.text) : undefined,
        }
      : undefined,
    // 工具结果结构化图片（§9-1 落盘 images 字段）；旧数据无该字段，ToolDetail 走
    // detectMedia 兜底解析 content。
    images: dto.images?.length ? dto.images : undefined,
    attachments: dto.attachments?.map((a) => ({
      id: a.id,
      name: a.name,
      path: a.path,
      type: a.type,
      mimeType: a.type,
      // data URL 直接透传；本地路径经 asset 协议转为可加载的预览 URL。
      url: getAssetUrl(a.path ?? ""),
    })),
  };
}
