// 聊天事件投影：审批与提问事件族——approval_auto_reviewed、审批 / 计划 / 目录授权请求、
// 审批收口（approval_resolved）、question_requested（独立提问弹窗）。
// 由 chatEventApplier 的 applyChatEvent 按序委托；不归本模块处理的事件返回 null。

import type { Message } from "../../types/chat";
import type { EngineEvent } from "../../types/engine";
import { updateMessage } from "./shared";
import type { ChatRuntimeCtx, ChatRuntimeState } from "./shared";

/** 在途卡去重键（ADR-018 D5）：审批卡以 `tool_call_id` 为身份——WS 重连重放或
 *  同一请求重复下发时不再叠加第二张卡；计划/目录卡沿用其内容键（与
 *  `approval_resolved` 的 `kind+key` 口径一致）。 */
function pendingKeyOf(event: EngineEvent): string | null {
  switch (event.type) {
    case "permission_required":
      return event.request.tool_call_id ? `approval:${event.request.tool_call_id}` : null;
    case "plan_proposed":
      return `plan:${event.plan}`;
    case "directory_requested":
      return `directory:${event.path}`;
    default:
      return null;
  }
}

export function applyApprovalEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState | null {
  const { sessionId } = ctx;

  switch (event.type) {
    case "approval_auto_reviewed": {
      // Auto 档 Critical 调用的 AI 审核标记（live-only，非阻塞）：approve / deny 已
      // 由后端桥落定，按 call_id 回填到对应工具行的 aiReviewed 字段（行尾「AI审核」
      // 小标记，reason 供悬停提示），不再另建留痕行；escalate 不标记（审核意见已
      // 并入随后下发的审批卡 `request.reason`）。后端 Phase 1 先发全部 ToolStart
      // 再执行 before_tool_call，行必已存在。
      if (event.decision === "escalate") return prev;
      const decision: "approve" | "deny" = event.decision;
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) =>
            m.role === "tool" &&
            m.toolStatus === "running" &&
            (m.toolCallId === event.tool_call_id || m.toolName === event.tool_name),
          (m) => ({
            ...m,
            aiReviewed: { decision, reason: event.reason || undefined },
          }),
        ),
      };
    }

    case "permission_required":
    case "plan_proposed":
    case "directory_requested": {
      const key = pendingKeyOf(event);
      if (key && prev.pendingApprovals.some((p) => pendingKeyOf(p.event) === key)) {
        return prev;
      }
      return {
        ...prev,
        pendingApprovals: [...prev.pendingApprovals, { event }],
      };
    }

    case "approval_resolved": {
      // 审批/提问/目录/计划卡唯一权威收口信号（无超时审批设计）：按 kind+key
      // 精确匹配在途卡并移除（发射点：人工回填真实结果 / 回合取消清扫 /
      // RunEnd 兜底）。终态不留痕——结果由工具执行行/失败行体现。
      const matches = (ev: EngineEvent): boolean => {
        switch (event.kind) {
          case "approval":
            return ev.type === "permission_required" && ev.request.tool_call_id === event.key;
          case "plan":
            return ev.type === "plan_proposed" && ev.plan === event.key;
          case "directory":
            return ev.type === "directory_requested" && ev.path === event.key;
          default:
            return false; // question 走 activeQuestion，单独处理
        }
      };
      return {
        ...prev,
        pendingApprovals: prev.pendingApprovals.filter((p) => !matches(p.event)),
        activeQuestion:
          event.kind === "question" && prev.activeQuestion?.tool_call_id === event.key
            ? null
            : prev.activeQuestion,
      };
    }

    case "question_requested": {
      // dsh 原则「事件不建行，行归 tool call」：提问即 AskUserQuestion 工具调用，
      // 行已由 tool_start 建立。本事件只设 activeQuestion 驱动提问卡，并把问题
      // 正文按 tool_call_id 挂回该运行行——tool_end 与投影合并（call_id 精确
      // 配对，缺失时回退工具名）据此收敛到同一行，消除 live 阶段提问双行重复。
      const pendingAsk = (m: Message) =>
        m.role === "tool" &&
        m.toolStatus === "running" &&
        m.sessionId === sessionId &&
        m.toolName === "AskUserQuestion" &&
        (m.toolCallId == null || m.toolCallId === event.tool_call_id);
      return {
        ...prev,
        activeQuestion: { message: event.message, schema: event.schema, tool_call_id: event.tool_call_id },
        messages: updateMessage(prev.messages, pendingAsk, (m) => ({
          ...m,
          toolCallId: event.tool_call_id,
          content: "提问中…",
          question: { message: event.message },
        })),
      };
    }

    default:
      return null;
  }
}
