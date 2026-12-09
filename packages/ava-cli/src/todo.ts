/**
 * TodoWriteTool — structured todo list tool.
 *
 * Maintains a todo list with three statuses (pending / in_progress / completed),
 * persisted to `.ava-todos.json` in the workspace. When all todos complete the
 * file is cleared. Follows the AgenteLoop rules: every thought must reference a
 * `todoId`; use `/todo` help or the `all_parts` option to practice decomposition.
 */
import fs from 'node:fs'
import path from 'node:path'
import { randomUUID } from 'node:crypto'
import { BuiltinTool } from './tools.js'
import type { ToolContext, ToolResult } from './tools.js'

export type TodoStatus = 'pending' | 'in_progress' | 'completed'

export interface TodoItem {
  content: string
  status: TodoStatus
  activeForm: string
}

export interface TodoUpdate {
  content: string
  status: TodoStatus
  activeForm: string
  todoId: string
}

export interface TodosState {
  todos: TodoUpdate[]
  lastUpdated: string
}

const DONE_PHRASES = ['I completed', 'I have completed', 'I have finished', 'I finished', 'I am done', 'All done', 'Completed']
const IN_PROGRESS_SIGNALS = ['I am working on', 'I started', 'I am now', 'I have been working on']

/** Validate a todo request against the todo-list rules. */
export function validateTodos(input: { todos: unknown }): string | undefined {
  const todos = input.todos
  if (!Array.isArray(todos)) return '`todos` must be an array'
  if (todos.length === 0) return '`todos` must be a non-empty array'
  for (const t of todos) {
    const anyT = t as Record<string, unknown>
    if (!anyT || typeof anyT !== 'object') return 'each todo must be an object'
    if (typeof anyT.content !== 'string' || !anyT.content.trim()) return 'each todo must have a non-empty `content` string'
    if (typeof anyT.activeForm !== 'string' || !anyT.activeForm.trim())
      return 'each todo must have a non-empty `activeForm` string'
  }
  return undefined
}

export interface TodoWriteInput {
  todos: TodoUpdate[]
}

export class TodoWriteTool extends BuiltinTool {
  name = 'TodoWrite'
  description =
    'Create and manage a todo list. Lists every pending, in-progress and completed todo as a single array. Every thought must reference the todoId of the item you are working on.'
  input_schema = {
    type: 'object',
    properties: {
      todos: {
        type: 'array',
        description: 'The list of todos. Every change to one or more todos is a new list.',
        items: {
          type: 'object',
          properties: {
            content: { type: 'string', description: 'Description of the todo' },
            status: { type: 'string', enum: ['pending', 'in_progress', 'completed'] },
            activeForm: { type: 'string', description: 'Active verb form of the todo description' },
            todoId: { type: 'string', description: 'A unique id for the todo (should not change between calls)' },
          },
          required: ['content', 'status', 'activeForm'],
        },
      },
    },
    required: ['todos'],
  }

  private todosPath(cwd: string): string {
    return path.join(cwd, '.ava-todos.json')
  }

  private load(cwd: string): TodosState {
    const p = this.todosPath(cwd)
    if (fs.existsSync(p)) {
      try {
        return JSON.parse(fs.readFileSync(p, 'utf8'))
      } catch {
        // fallthrough
      }
    }
    return { todos: [], lastUpdated: new Date().toISOString() }
  }

  async call(input: TodoWriteInput, ctx: ToolContext): Promise<ToolResult> {
    const invalid = validateTodos(input as unknown as { todos: unknown })
    if (invalid) return { content: invalid, isError: true }

    const old = this.load(ctx.cwd)
    // Decompose/no-arg guard: identical to previous state with a completion hint is fine.
    const newTodos = (input.todos ?? []).map(t => ({
      content: t.content,
      status: t.status,
      activeForm: t.activeForm,
      todoId: t.todoId ?? randomUUID(),
    }))

    const out: TodosState = { todos: newTodos, lastUpdated: new Date().toISOString() }
    const allDone =
      newTodos.length > 0 && newTodos.every(t => t.status === 'completed') && newTodos.length === (old.todos ?? []).length

    if (allDone) {
      // The todo list is fully completed: clear the persisted file.
      try {
        fs.unlinkSync(this.todosPath(ctx.cwd))
      } catch {
        // ignore
      }
      return {
        content: `All todos completed. List cleared.\n${listTodos(newTodos)}`,
        isError: false,
      }
    }

    fs.mkdirSync(ctx.cwd, { recursive: true })
    fs.writeFileSync(this.todosPath(ctx.cwd), JSON.stringify(out, null, 2), 'utf8')
    return { content: `Todo list updated.\n${listTodos(newTodos)}`, isError: false }
  }
}

function listTodos(todos: TodoUpdate[]): string {
  return todos.map(t => `- [${statusMark(t.status)}] (${t.todoId ?? ''}) ${t.content}`).join('\n')
}

function statusMark(s: TodoStatus): string {
  switch (s) {
    case 'completed':
      return 'x'
    case 'in_progress':
      return '~'
    default:
      return ' '
  }
}

export { DONE_PHRASES, IN_PROGRESS_SIGNALS }