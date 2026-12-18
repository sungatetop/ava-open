// 聊天事件应用逻辑（纯函数 reducer）：把引擎事件流折叠成聊天运行时状态。
// 由全局 chatStore 与 CanvasChatView（每个 chat 标签自包含）共享，保证两处行为一致，
// 避免在「主对话」与「画布内嵌聊天」之间重复实现同一套流式/工具/审批/提问逻辑。
//
// 事件族已按域拆到 ./appliers/（输入 / 流式 / 压缩 / 子代理 / 审批）：本文件只保留
// 对外入口（reduceChatEvent）、副作用推导（chatEventEffects）、未决请求回填
// （hydratePendingRequests）与收卡（resolveApprovalCards），并重新导出共享类型与工具，
// 使既有 import 路径保持不变。

import type { Message } from "../types/chat";
import type { EngineEvent, ApprovalReply } from "../types/engine";
import { FILE_MUTATING_TOOLS } from "../constants/toolNames";
import { RETRY_FINALIZING_EVENTS, closeOpenRetries, nextId } from "./appliers/shared";
import type {
  ActiveQuestion,
  ChatRuntimeCtx,
  ChatRuntimeEffects,
  ChatRuntimeState,
  PendingApproval,
} from "./appliers/shared";
import { applyApprovalEvent } from "./appliers/approvalApplier";
import { applyCompactionEvent } from "./appliers/compactionApplier";
import { applyInputEvent } from "./appliers/inputApplier";
import { applyStreamEvent } from "./appliers/streamApplier";
import { applySubagentEvent } from "./appliers/subagentApplier";

export {
  COMPACT_AUTO_TEXT,
  COMPACT_RUNNING_TEXT,
  compactRunningCard,
  nextId,
  noticeToMessage,
  parseSubagentAgentId,
  parseSubagentResultOutput,
  parseWorkflowRun,
  upsertCompactDivider,
} from "./appliers/shared";
export type {
  ActiveQuestion,
  ChatRuntimeCtx,
  ChatRuntimeEffects,
  ChatRuntimeState,
  PendingApproval,
} from "./appliers/shared";

/** 按回填内容精确收卡（乐观本地收口）：只关本次提交对应的卡——审批按
 *  tool_call_id、计划按 plan 文本匹配；无键可匹配的旧形态回填保守全收。
 *  WS `approval_resolved` 事件为权威收口信号，本地移除消除事件往返延迟。 */
export function resolveApprovalCards(
  state: ChatRuntimeState,
  reply: ApprovalReply,
): ChatRuntimeState {
  const matchesReply = (ev: EngineEvent): boolean => {
    if (reply.plan !== undefined) {
      return ev.type === "plan_proposed" && ev.plan === reply.plan;
    }
    if (reply.tool_call_id) {
      return ev.type === "permission_required" && ev.request.tool_call_id === reply.tool_call_id;
    }
    return true;
  };
  return {
    ...state,
    // 终态不留痕：命中卡片直接移除（结果由工具执行行/失败行体现）。
    pendingApprovals: state.pendingApprovals.filter((p) => !matchesReply(p.event)),
  };
}

/** 从事件推导需要触发的副作用（纯函数，供调用方在 setState 之外执行）。 */
export function chatEventEffects(event: EngineEvent): ChatRuntimeEffects {
  switch (event.type) {
    case "tool_end": {
      const fileChanged = !event.is_error && FILE_MUTATING_TOOLS.has(event.name);
      return { fileChanged, refreshSessions: false, goalChanged: false };
    }
    case "run_end":
      // run 终态（单帧收口）兜底刷新文件树与列表，覆盖 bash/PowerShell 等间接操作。
      return { fileChanged: true, refreshSessions: true, goalChanged: false };
    case "workspace_changes":
      // 本轮改动汇总到达（turn 级确认信号）：确定性刷新文件树。与 tool_end
      // 白名单 / run_end 兜底并存；白名单外的间接写由本信号补齐。
      return { fileChanged: true, refreshSessions: false, goalChanged: false };
    case "notice":
      // 后端广播的 goal 状态变更（kind=goal_updated）→ 刷新 goalStore。
      return { fileChanged: false, refreshSessions: false, goalChanged: event.kind === "goal_updated" };
    default:
      return { fileChanged: false, refreshSessions: false, goalChanged: false };
  }
}

/** 服务端未决审批/提问事件（GET /v1/sessions/{id}/approvals）→ 运行态回填：
 *  permission_required / plan_proposed / directory_requested → pendingApprovals；
 *  question_requested → activeQuestion，并补建内联 AskUserQuestion 工具消息
 *  （与 live 折叠产物同构，回答回填才有落点）。供刷新/切会话恢复，
 *  chatStore 与 CanvasChatView 共用；引擎重启后未决表为空，返回空值即自然一致。 */
export function hydratePendingRequests(
  events: EngineEvent[],
  sessionId: string,
): {
  pendingApprovals: PendingApproval[];
  activeQuestion: ActiveQuestion | null;
  questionMessage: Message | null;
} {
  const pendingApprovals: PendingApproval[] = [];
  let activeQuestion: ActiveQuestion | null = null;
  let questionMessage: Message | null = null;
  for (const event of events) {
    if (
      event.type === "permission_required" ||
      event.type === "plan_proposed" ||
      event.type === "directory_requested"
    ) {
      pendingApprovals.push({ event });
    } else if (event.type === "question_requested" && activeQuestion === null) {
      activeQuestion = { message: event.message, schema: event.schema, tool_call_id: event.tool_call_id };
      questionMessage = {
        id: nextId("q"),
        role: "tool",
        content: "提问中…",
        timestamp: new Date().toISOString(),
        sessionId,
        // tool_call_id 贯通（行归 tool call）：tool_end / 投影合并按其精确
        // 配对收尾该行，无需回退工具名。
        toolCallId: event.tool_call_id,
        toolName: "AskUserQuestion",
        toolStatus: "running",
        question: { message: event.message },
      };
    }
  }
  return { pendingApprovals, activeQuestion, questionMessage };
}

/** 服务端队列快照（GET /v1/sessions/{id}/queue）→ 排队气泡（B-3 队列恢复）。
 *
 *  刷新 / 切会话后 QueueDock 的数据源是 `messages` 里 `steerState === "queued"`
 *  的气泡，而排队条目在注入前不进 transcript（journal notice 被投影过滤），
 *  故必须由本函数按服务端快照补建气泡——否则排队项在 UI 上消失，用户既看不到
 *  也无法撤回/编辑，而它们仍会被消费。
 *
 *  与 live `input_queued` 同构：id 用服务端条目 id 作 `steerItemId`（后续
 *  `input_injected` / `input_queued_cancelled` 按 id 精确命中）；`steerChannel`
 *  按通道映射（steering → steer 插话 / follow_up → queue 排队）。 */
export function hydrateQueuedMessages(
  entries: { id: string; channel: "steering" | "follow_up"; text: string }[],
  sessionId: string,
): Message[] {
  return entries.map((entry) => ({
    id: nextId("msg"),
    role: "user" as const,
    content: entry.text,
    timestamp: new Date().toISOString(),
    sessionId,
    steerState: "queued" as const,
    steerItemId: entry.id,
    steerChannel: entry.channel === "steering" ? ("steer" as const) : ("queue" as const),
  }));
}

export function reduceChatEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState {
  // 模型恢复输出 / 回合推进 / 失败收尾 → 收敛打开中的重试行（「正在重试」→「已自动重试 N 次」）。
  const state = RETRY_FINALIZING_EVENTS.has(event.type)
    ? { ...prev, messages: closeOpenRetries(prev.messages) }
    : prev;
  return applyChatEvent(state, event, ctx);
}

/** 事件分派：按事件族委托给各子 applier；无子 applier 认领 → 状态不变。 */
function applyChatEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState {
  return (
    applyInputEvent(prev, event, ctx) ??
    applyStreamEvent(prev, event, ctx) ??
    applyCompactionEvent(prev, event, ctx) ??
    applySubagentEvent(prev, event, ctx) ??
    applyApprovalEvent(prev, event, ctx) ??
    prev
  );
}
