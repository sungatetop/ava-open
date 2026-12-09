// 团队成员引擎事件应用（纯函数）：把包装的成员事件流折叠进团队消息列表。
// 与主会话 chatEventApplier 的渲染语义一致（思考流式/内容流式/工具卡片），
// 但按成员身份（subagent.agent_id）定位运行态消息，支持并行成员交错渲染。

import { Message } from "../types/chat";
import { EngineEvent } from "../types/engine";

/** 从后往前定位该成员**本轮**流式中的 assistant 消息（pending）。
 *  必须按轮次限定：上一轮遗留的 pending 若被本轮 delta 命中，会把新内容写进旧轮次
 *  分组，导致旧轮次持续增长、新轮次永远空白。 */
function memberPendingIndex(
  messages: Message[],
  memberId: string,
  turn: number,
): number {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (
      m.role === "assistant" &&
      m.pending &&
      m.subagent?.agent_id === memberId &&
      (m.teamTurn ?? 0) === turn
    ) {
      return i;
    }
  }
  return -1;
}

/** 从后往前定位该成员运行中的工具消息（按工具名精确匹配）。 */
function memberToolRunningIndex(
  messages: Message[],
  memberId: string,
  toolName: string,
): number {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (
      m.role === "tool" &&
      m.toolStatus === "running" &&
      m.toolName === toolName &&
      m.subagent?.agent_id === memberId
    ) {
      return i;
    }
  }
  return -1;
}

/** 消息 id 单调序列：避免同毫秒事件（如并行工具调用）产生重复 React key。 */
let idSeq = 0;
function nextId(prefix: string, memberId: string): string {
  idSeq += 1;
  return `${prefix}-${memberId}-${idSeq}`;
}

function baseMsg(memberId: string, name: string) {
  return {
    sender: name || memberId,
    subagent: { label: name || memberId, agent_id: memberId },
  };
}

/** 应用单个成员引擎事件，返回新消息数组（不可变更新）。
 *  turn 为成员轮次编号：写入每条消息 teamTurn，供前端按「成员 × 轮次」分组独立时间轴。 */
export function applyMemberEvent(
  messages: Message[],
  memberId: string,
  name: string,
  event: EngineEvent,
  turn: number,
): Message[] {
  const next = [...messages];
  const ts = new Date().toISOString();
  const teamTurn = { teamTurn: turn };
  switch (event.type) {
    case "reasoning_delta": {
      // 思考流式：追加到成员当前 pending 消息的 thinking，无则新建（ThinkingBlock 自动展开）。
      const i = memberPendingIndex(next, memberId, turn);
      if (i >= 0) {
        next[i] = { ...next[i], thinking: (next[i].thinking ?? "") + event.text };
      } else {
        next.push({
          id: nextId("ms", memberId),
          role: "assistant",
          content: "",
          thinking: event.text,
          pending: true,
          timestamp: ts,
          ...teamTurn,
          ...baseMsg(memberId, name),
        });
      }
      return next;
    }
    case "assistant_delta": {
      // 内容流式。
      const i = memberPendingIndex(next, memberId, turn);
      if (i >= 0) {
        next[i] = { ...next[i], content: next[i].content + event.text };
      } else {
        next.push({
          id: nextId("ms", memberId),
          role: "assistant",
          content: event.text,
          pending: true,
          timestamp: ts,
          ...teamTurn,
          ...baseMsg(memberId, name),
        });
      }
      return next;
    }
    case "tool_start": {
      // 工具边界：先落定该成员当前流式消息。否则 pending 跨工具存活，后续 delta
      // 会追加进工具卡之前的旧消息，final 覆盖后整轮回答坍缩到工具卡之前
      // （tool 卡被挤到最后）。落定后下一段 delta 新建于工具卡之后，
      // 消息形态与主界面「每轮独立消息 + 工具卡时序交错」一致。
      const i = memberPendingIndex(next, memberId, turn);
      if (i >= 0) next[i] = { ...next[i], pending: false };
      next.push({
        id: nextId("mt", memberId),
        role: "tool",
        content: `工具执行中：${event.name}`,
        timestamp: ts,
        toolName: event.name,
        toolArgs: event.args,
        toolStatus: "running",
        ...teamTurn,
        ...baseMsg(memberId, name),
      });
      return next;
    }
    case "tool_end": {
      const i = memberToolRunningIndex(next, memberId, event.name);
      if (i >= 0) {
        next[i] = {
          ...next[i],
          content: event.result ?? `工具${event.is_error ? "失败" : "完成"}：${event.name}`,
          toolStatus: event.is_error ? "error" : "success",
          toolReason: event.reason || undefined,
        };
      }
      return next;
    }
    case "run_end":
      // run 终态单帧（退役 error/interrupted）：先落定该成员本轮遗留的流式消息，
      // 否则成员回合结束后「思考中」会一直挂到下一轮（团队仍在运行，不会触发全局落定）。
      {
        const i = memberPendingIndex(next, memberId, turn);
        if (i >= 0) next[i] = { ...next[i], pending: false };
      }
      // model_error 时渲染成员错误行
      //（与主会话 noticeToMessage 产物同构；uuid 同源但成员区按序追加即可）。
      if (event.outcome === "model_error") {
        next.push({
          id: nextId("me", memberId),
          role: "tool",
          content: `发生错误：${event.errors?.join("\n") || "模型调用失败"}`,
          timestamp: ts,
          toolStatus: "error",
          ...teamTurn,
          ...baseMsg(memberId, name),
        });
      }
      return next;
    default:
      // turn_start/turn_end/notice/permission 等不进消息区
      return messages;
  }
}
