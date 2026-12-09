// TodoWrite 步骤摘要与清单提取：live（todo_updated 事件折叠）与历史回读
//（chatStore / CanvasChatView 的 toMessage）共用，保证两路径的步骤内容一致（R#8）。
import type { TodoItem } from "../types/chat";

/** TodoWrite 步骤行摘要文案（live 折叠与历史回读共用同一短语）。 */
export function todoSummary(todos: TodoItem[]): string {
  return `任务清单更新：${todos.length} 项`;
}

/** 从 TodoWrite 工具消息解析任务清单：优先取调用参数（args 优先于结果 JSON，
 *  与 TurnGroup 的 todo 分段口径一致），回退解析结果 JSON 的 newTodos/oldTodos。 */
export function todoListOf(
  toolArgs: Record<string, unknown> | undefined,
  content: string,
): TodoItem[] | null {
  const viaArgs = (toolArgs as { todos?: TodoItem[] } | undefined)?.todos;
  if (Array.isArray(viaArgs)) return viaArgs;
  try {
    const data = JSON.parse(content) as { newTodos?: TodoItem[]; oldTodos?: TodoItem[] };
    if (Array.isArray(data.newTodos)) return data.newTodos;
    if (Array.isArray(data.oldTodos)) return data.oldTodos;
  } catch {
    // content 为中文摘要文本（live 折叠产物）时忽略解析失败
  }
  return null;
}
