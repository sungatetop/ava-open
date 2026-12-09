// AskUserQuestion 工具结果解析：live（tool_end 事件折叠）与历史回读
//（chatStore / CanvasChatView 的 toMessage）共用，保证两路径的 question 字段同构（R#7）。
import type { Message } from "../types/chat";

/** AskUserQuestion 结果 JSON 的解析产物。 */
export interface QuestionResult {
  question?: string;
  answer?: string;
  cancelled?: boolean;
}

/** 解析 AskUserQuestion 结果 JSON。引擎结果形如 `{ question, answer, cancelled }`
 *  （提问正文随结果落盘，R#7）；旧数据可能只有 `{ cancelled: true }` 或原始表单
 *  JSON（无 question 正文，此时降级返回可解析部分，解析失败返回 null）。 */
export function parseQuestionResult(content: string | null | undefined): QuestionResult | null {
  if (!content) return null;
  try {
    const parsed = JSON.parse(content) as {
      question?: unknown;
      answer?: unknown;
      cancelled?: unknown;
    };
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const question = typeof parsed.question === "string" ? parsed.question : undefined;
    const cancelled = parsed.cancelled === true;
    let answer: string | undefined;
    if (typeof parsed.answer === "string") {
      answer = parsed.answer;
    } else if (parsed.answer !== undefined && parsed.answer !== null) {
      answer = JSON.stringify(parsed.answer);
    }
    if (question === undefined && !cancelled && answer === undefined) return null;
    return { question, answer, cancelled };
  } catch {
    return null;
  }
}

/** 解析结果 → Message.question 字段（无有效内容返回 undefined）。 */
export function messageQuestion(content: string | null | undefined): Message["question"] {
  const parsed = parseQuestionResult(content);
  if (!parsed) return undefined;
  return { message: parsed.question ?? "", answer: parsed.answer, cancelled: parsed.cancelled };
}
