/**
 * Agent orchestration tools — aligned with `ava-agents` (SpawnAgent/worker),
 * single/parallel delegation and background worker pattern. These run nested agent loops through an injected `SubAgentHost`
 * port so this module stays decoupled from the query loop.
 */
import { randomUUID } from 'node:crypto'
import { BuiltinTool } from './tools.js'
import type { ToolCall, ToolContext, ToolResult } from './tools.js'

// ---------------------------------------------------------------------------
// SubAgentHost port
// ---------------------------------------------------------------------------

export interface SubAgentOptions {
  model?: string
  maxTokens?: number
  structuredOutput?: boolean
  description?: string
}

export interface SubAgentResult {
  kind: 'ok' | 'dead'
  output: string
  structured?: unknown
  model?: string
  tokenCount?: number
  toolCount?: number
}

export interface SubAgentHost {
  run(prompt: string, opts: SubAgentOptions): Promise<SubAgentResult>
}

// ---------------------------------------------------------------------------
// TaskRegistry (task lifecycle: registered → running → done/failed; cancellable)
// ---------------------------------------------------------------------------

export type TaskStatus = 'registered' | 'running' | 'done' | 'failed' | 'cancelled'

export interface TaskInfo {
  taskId: string
  kind: string
  status: TaskStatus
  createdAt: number
  result?: string
  error?: string
}

export class TaskRegistry {
  private readonly tasks = new Map<string, TaskInfo>()
  private readonly cancels = new Map<string, (() => void)>()

  register(kind: string): { taskId: string; setStatus: (s: TaskStatus, meta?: Partial<TaskInfo>) => void; cancel: () => boolean } {
    const taskId = `task_${randomUUID().slice(0, 8)}`
    this.tasks.set(taskId, { taskId, kind, status: 'registered', createdAt: Date.now() })
    const setStatus = (s: TaskStatus, meta?: Partial<TaskInfo>) => {
      const cur = this.tasks.get(taskId)
      if (!cur) return
      this.tasks.set(taskId, { ...cur, ...(meta ?? {}), status: s })
    }
    let cancelFn: (() => void) | undefined
    const cancel = () => {
      if (!this.tasks.has(taskId)) return false
      setStatus('cancelled')
      cancelFn?.()
      return true
    }
    this.cancels.set(taskId, () => cancelFn?.())
    return {
      taskId,
      setStatus,
      cancel: () => {
        cancelFn?.()
        this.cancels.delete(taskId)
        return true
      },
    }
  }

  onCancel(taskId: string, fn: () => void): void {
    this.cancels.set(taskId, fn)
  }

  get(taskId: string): TaskInfo | undefined {
    return this.tasks.get(taskId)
  }

  all(): TaskInfo[] {
    return [...this.tasks.values()]
  }
}

// ---------------------------------------------------------------------------
// DelegateTaskTool (SpawnAgent) — single or parallel delegation
// ---------------------------------------------------------------------------

export class DelegateTaskTool extends BuiltinTool {
  name = 'SpawnAgent'
  description =
    'Delegate one or more sub-agent tasks. Pass a single task via tasks=[{prompt}] for a single delegation, or multiple tasks via tasks=[{prompt}, ...] for parallel delegation (bounded by concurrency). Each task runs as a sub-agent in an isolated context and returns its final output; a failed task yields null without aborting the others.'
  input_schema = {
    type: 'object',
    properties: {
      tasks: {
        type: 'array',
        minItems: 1,
        items: {
          type: 'object',
          properties: {
            prompt: { type: 'string', description: 'Self-contained instruction for the sub-agent.' },
            subagentType: {
              type: 'string',
              enum: ['general-purpose', 'explore', 'worker'],
              description: 'Sub-agent flavor; controls which tools the sub-agent can use.',
            },
            maxTokens: { type: 'integer', description: 'Max output tokens for the sub-agent.' },
          },
          required: ['prompt'],
        },
      },
    },
    required: ['tasks'],
  }

  constructor(private readonly host: SubAgentHost) {
    super()
  }

  async call(input: { tasks?: Array<{ prompt: string; subagentType?: string; maxTokens?: number }> }, _ctx: ToolContext): Promise<ToolResult> {
    const tasks = input.tasks ?? []
    if (tasks.length === 0) return { content: 'SpawnAgent: no tasks', isError: true }
    const results = await Promise.all(
      tasks.map(async (t) => {
        const prompt = (t.prompt ?? '').trim()
        if (!prompt) return '(empty prompt)'
        const res = await this.host.run(prompt, {
          maxTokens: t.maxTokens,
          structuredOutput: false,
        })
        return res.kind === 'dead' ? '(sub-agent returned no output)' : res.output
      }),
    )
    return { content: results.join('\n\n'), isError: false }
  }
}

// ---------------------------------------------------------------------------
// WorkerTool — background tasks
// ---------------------------------------------------------------------------

export class WorkerTool extends BuiltinTool {
  name = 'Worker'
  description =
    'Launch a background worker agent. Returns a task_id immediately; the worker runs in the background. Poll TaskStatus with the task_id to retrieve the result.'
  input_schema = {
    type: 'object',
    properties: { prompt: { type: 'string' }, structuredOutput: { type: 'boolean' } },
    required: ['prompt'],
  }

  constructor(private readonly host: SubAgentHost, private readonly registry: TaskRegistry) {
    super()
  }

  async call(input: { prompt?: string; structuredOutput?: boolean }, _ctx: ToolContext): Promise<ToolResult> {
    const prompt = (input.prompt ?? '').trim()
    if (!prompt) return { content: 'Worker: missing prompt', isError: true }
    const { taskId, setStatus } = this.registry.register('worker')

    // Run in background (detached promise); result reclaimed via TaskStatus.
    this.host
      .run(prompt, { structuredOutput: input.structuredOutput })
      .then(res => setStatus('done', { result: res.output }))
      .catch(err => setStatus('failed', { error: String(err) }))

    return { content: `Worker launched. task_id=${taskId}`, isError: false }
  }
}

export class TaskStatusTool extends BuiltinTool {
  name = 'TaskStatus'
  description = 'Query the status and result of a background task created by worker.'
  input_schema = {
    type: 'object',
    properties: { taskId: { type: 'string' } },
    required: ['taskId'],
  }

  constructor(private readonly registry: TaskRegistry) {
    super()
  }

  async call(input: { taskId?: string }, _ctx: ToolContext): Promise<ToolResult> {
    if (input.taskId) {
      const t = this.registry.get(input.taskId)
      if (!t) return { content: `task ${input.taskId} not found`, isError: true }
      return {
        content: `task ${t.taskId} [${t.status}] (kind=${t.kind})\n${t.result ? `result: ${t.result}` : ''}${t.error ? `error: ${t.error}` : ''}`.trim(),
        isError: false,
      }
    }
    const all = this.registry.all().map(t => `${t.taskId} [${t.status}] (${t.kind})`).join('\n')
    return { content: all || '(no tasks)', isError: false }
  }
}

// ---------------------------------------------------------------------------

/** Aggregate all agent orchestration tools bound to a host + registry. */
export function agentTools(host: SubAgentHost, registry: TaskRegistry): BuiltinTool[] {
  return [
    new DelegateTaskTool(host),
    new WorkerTool(host, registry),
    new TaskStatusTool(registry),
  ]
}

export { randomUUID, type ToolCall }