/**
 * Query engine — the core agent loop.
 *
 * Consumes the provider stream, executes tool calls, feeds tool results back,
 * and emits lifecycle events. Persists each turn to the session transcript.
 */
import type { CliConfig } from './config.js'
import type { Message, Provider, ToolSchema } from './provider.js'
import { makePermissionEngine, type PermissionMode } from './tools.js'
import type { PermissionEngine, ToolContext } from './tools.js'
import { ToolRegistry } from './tools.js'
import type { AbstractSession, SessionItem } from './transcript.js'
import { FileSession, toolResultBlock, toolUseBlock, uuid } from './transcript.js'

export type TurnEvent =
  | { type: 'turn-start'; input: string }
  | { type: 'assistant-delta'; text: string }
  | { type: 'tool-proposed'; name: string }
  | { type: 'tool-started'; name: string; id: string }
  | { type: 'tool-finished'; name: string; id: string; isError: boolean }
  | { type: 'assistant-message'; text: string }
  | { type: 'todo-updated'; count: number }
  | { type: 'turn-end'; status: 'completed' | 'error' | 'canceled'; iterations: number }

export interface EngineOptions {
  config: CliConfig
  provider: Provider
  registry?: ToolRegistry
  permissionMode?: PermissionMode
  permissionEngine?: PermissionEngine
  session?: AbstractSession
  systemPrompt?: string
  maxIterations?: number
  maxTokens?: number
  tools?: ToolSchema[]
  signal?: AbortSignal
  /** JSON Schema (as a JSON string) the final text output must satisfy. */
  jsonSchema?: string
  /** Maximum USD budget before the loop stops early. */
  maxBudgetUsd?: number
  /** resolution for sub-agent loop; if absent, sub-agent tools error out */
  subAgentRunner?: (prompt: string, opts: { model?: string; maxTokens?: number }) => Promise<{ output: string; model?: string }>
}

const DEFAULT_SYSTEM_PROMPT = [
  'You are Ava (ava-cli), a TypeScript agent loop implementation.',
  'You help the user by planning, writing files, running commands, and reflecting on the result.',
  'If you take multiple steps, maintain a todo list with TodoWrite, referencing todoIds.',
  'Be concise and efficient. Stop when the task is complete.',
  'You may invoke tools. After each tool call, think about the result before continuing.',
].join('\n')

export class Engine {
  private readonly config: CliConfig
  private readonly provider: Provider
  private readonly registry: ToolRegistry
  private readonly permission: PermissionEngine
  private readonly session: AbstractSession | null
  private readonly systemPrompt: string
  private readonly maxIterations: number
  private readonly maxTokens?: number
  private readonly extraTools?: ToolSchema[]
  private readonly signal?: AbortSignal
  private readonly subRunner: EngineOptions['subAgentRunner']
  private readonly jsonSchema?: string
  private readonly maxBudgetUsd?: number

  /** transcript items from prior turns (persisted continuity). */
  private readonly messages: Message[] = []

  /** accumulated usage across the loop for cost accounting. */
  private totalInputTokens = 0
  private totalOutputTokens = 0
  private totalCostUsd = 0

  constructor(opts: EngineOptions) {
    this.config = opts.config
    this.provider = opts.provider
    this.registry = opts.registry ?? new ToolRegistry()
    this.permission = opts.permissionEngine ?? makePermissionEngine(opts.permissionMode ?? 'default')
    this.session = opts.session ?? null
    this.systemPrompt = opts.systemPrompt ?? DEFAULT_SYSTEM_PROMPT
    this.maxIterations = opts.maxIterations ?? 12
    this.maxTokens = opts.maxTokens
    this.extraTools = opts.tools
    this.signal = opts.signal
    this.subRunner = opts.subAgentRunner
    this.jsonSchema = opts.jsonSchema
    this.maxBudgetUsd = opts.maxBudgetUsd
  }

  /** Seed prior messages when resuming a session. */
  seedWith(messages: Message[]): void {
    this.messages.push(...messages)
  }

  /**
   * Run a single user turn and yield lifecycle events.
   * @returns final text output
   */
  async *turn(input: string): AsyncGenerator<TurnEvent, string> {
    yield { type: 'turn-start', input }

    const system: Message = { role: 'system', content: this.systemPrompt }
    const tx = this.session
    let lastParent: string | null = null

    if (tx) {
      const userItem: SessionItem = { type: 'user', uuid: uuid(), parentUuid: null, content: [{ type: 'text', text: input }] }
      tx.append(userItem)
      lastParent = userItem.uuid
    }

    const messageStore: Message[] = [...this.messages]
    let iterations = 0
    let finalText = ''

    try {
      for (; iterations < this.maxIterations; iterations++) {
        const userMsg: Message = iterations === 0 ? { role: 'user', content: input } : { role: 'user', content: input }
        const toolSchemas = this.extraTools?.length ? this.extraTools : this.registry.schemas()
        const messages: Message[] = [system, ...messageStore, userMsg]

        const stream = this.provider.streamChat({
          messages,
          tools: toolSchemas,
          model: this.config.model,
          temperature: this.config.settings.temperature,
          maxTokens: this.maxTokens,
        })

        let accumulatedText = ''
        const toolCalls: { id: string; name: string; input: Record<string, unknown> }[] = []
        let usage: { input_tokens?: number; output_tokens?: number } | undefined

        for await (const ev of stream) {
          if (ev.type === 'delta') {
            accumulatedText += ev.text
            yield { type: 'assistant-delta', text: ev.text }
          } else if (ev.type === 'tool_use') {
            toolCalls.push({ id: ev.id, name: ev.name, input: (ev.input ?? {}) as Record<string, unknown> })
            yield { type: 'tool-proposed', name: ev.name }
          } else if (ev.type === 'done') {
            usage = ev.usage
          }
        }

        this.trackUsage(usage)
        if (this.budgetExhausted()) {
          yield { type: 'assistant-message', text: `Budget exceeded ($${this.totalCostUsd.toFixed(4)} > $${this.maxBudgetUsd}). Stopping.` }
          yield { type: 'turn-end', status: 'completed', iterations: iterations + 1 }
          return `Budget exceeded ($${this.totalCostUsd.toFixed(4)}). Stopped by --max-budget-usd.`
        }

        if (toolCalls.length === 0) {
          finalText = accumulatedText || input

          // Structured-output mode: require schema-valid JSON, else nudge and retry.
          if (this.jsonSchema && !schemaValid(this.jsonSchema, finalText)) {
            const hint = `Your previous reply did not produce valid JSON matching the schema. Return ONLY a JSON object satisfying: ${this.jsonSchema}`
            if (accumulatedText.trim()) {
              lastParent = this.persistAssistant(tx, lastParent, accumulatedText)
              messageStore.push({ role: 'assistant', content: accumulatedText })
            }
            messageStore.push({ role: 'user', content: hint })
            continue
          }

          if (accumulatedText.trim()) {
            lastParent = this.persistAssistant(tx, lastParent, accumulatedText)
            messageStore.push({ role: 'assistant', content: accumulatedText })
          }
          yield { type: 'assistant-message', text: accumulatedText }
          yield { type: 'turn-end', status: 'completed', iterations: iterations + 1 }
          return accumulatedText
        }

        // Persist assistant message (text + tool_use blocks) and track lineage.
        const blocks: NonNullable<SessionItem['content']> = []
        if (accumulatedText) blocks.push({ type: 'text', text: accumulatedText })
        for (const tc of toolCalls) blocks.push(toolUseBlock(tc.id, tc.name, tc.input))
        lastParent = this.persistAssistant(tx, lastParent, blocks)

        const assistantContent: Message['content'] = []
        if (accumulatedText) assistantContent.push({ type: 'text', text: accumulatedText })
        for (const tc of toolCalls) assistantContent.push({ type: 'tool_use', id: tc.id, name: tc.name, input: tc.input })
        messageStore.push({ role: 'assistant', content: assistantContent })

        // Execute tool calls, collect results.
        const results: string[] = []
        for (const call of toolCalls) {
          yield { type: 'tool-started', name: call.name, id: call.id }
          const perm = this.permission.evaluate(call.name, call.input)
          let resultText: string
          let isError = false
          if (!perm.allowed) {
            resultText = `Permission denied for tool "${call.name}"`
            isError = true
          } else {
            const tool = this.registry.get(call.name)
            try {
              const res = tool ? await tool.call(call.input, this.toolCtx()) : await this.dispatchUnknown(call)
              resultText = res.isError ? res.content : res.content
              isError = res.isError
            } catch (e) {
              resultText = `Tool error: ${String(e)}`
              isError = true
            }
          }
          if (call.name === 'TodoWrite') yield { type: 'todo-updated', count: 0 }
          if (tx) {
            const resItem: SessionItem = { type: 'user', uuid: uuid(), parentUuid: lastParent ?? null, content: [toolResultBlock(call.id, resultText, isError)], isMeta: true }
            tx.append(resItem)
            lastParent = resItem.uuid
          }
          results.push(resultText)
          yield { type: 'tool-finished', name: call.name, id: call.id, isError }
        }

        // Feed tool results back as a user message for the next iteration.
        const toolsResultMsg: Message = { role: 'user', content: results.join('\n') }
        messageStore.push({ role: 'user', content: results.join('\n') })
        void toolsResultMsg
      }

      finalText = finalText || 'Reached max iterations without a final answer.'
      yield { type: 'turn-end', status: 'completed', iterations: this.maxIterations }
      return finalText
    } catch (e) {
      const msg = String(e)
      yield { type: 'turn-end', status: this.signal?.aborted ? 'canceled' : 'error', iterations }
      throw new Error(msg)
    } finally {
      if (tx) {
        tx.append({ type: 'result', uuid: uuid(), parentUuid: lastParent ?? null, output: { type: 'text' } })
      }
    }
  }

  private toolCtx(): ToolContext {
    return { workspace: this.config.workspace, cwd: this.config.workspace, signal: this.signal }
  }

  /** Accumulate token usage and estimate cost against the budget. */
  private trackUsage(usage?: { input_tokens?: number; output_tokens?: number }): void {
    if (!usage) return
    const input = usage.input_tokens ?? 0
    const output = usage.output_tokens ?? 0
    this.totalInputTokens += input
    this.totalOutputTokens += output
    // Reference rates (per 1M tokens): $3 input / $15 output.
    this.totalCostUsd += (input * 3 + output * 15) / 1_000_000
  }

  private budgetExhausted(): boolean {
    return this.maxBudgetUsd !== undefined && this.totalCostUsd >= this.maxBudgetUsd
  }

  private async dispatchUnknown(call: { id: string; name: string; input: Record<string, unknown> }): Promise<{ content: string; isError: boolean }> {
    if ((call.name === 'Task' || call.name === 'AgentTool') && this.subRunner) {
      const prompt = String(call.input.prompt ?? call.input.description ?? '')
      const res = await this.subRunner(prompt, { model: String(call.input.model ?? '') || undefined })
      return { content: res.output, isError: res.output.trim().length === 0 }
    }
    if (call.name === 'Task' || call.name === 'AgentTool') {
      return { content: 'Task: sub-agent runner not configured.', isError: true }
    }
    const known = this.registry.all().map(t => t.name).join(', ')
    return { content: `Unknown tool "${call.name}". Available tools: ${known}`, isError: true }
  }

  private persistAssistant(
    tx: AbstractSession | null,
    parent: string | null,
    textOrBlocks: string | SessionItem['content'],
  ): string | null {
    if (!tx) return null
    const content: NonNullable<SessionItem['content']> =
      typeof textOrBlocks === 'string' ? [{ type: 'text', text: textOrBlocks }] : (textOrBlocks as NonNullable<SessionItem['content']>)
    if (!content.length) return parent
    const item: SessionItem = { type: 'assistant', uuid: uuid(), parentUuid: parent ?? null, content }
    tx.append(item)
    return item.uuid
  }
}

export function createSession(config: CliConfig, sessionId?: string): AbstractSession {
  return new FileSession(config.dataDir, config.workspace, sessionId)
}

// ---------------------------------------------------------------------------
// Minimal JSON Schema validator (subset sufficient for structured output)
// ---------------------------------------------------------------------------

/** Parse a JSON Schema string; returns undefined if not a valid schema object. */
function parseSchema(raw: string): Record<string, unknown> | undefined {
  try {
    const obj = JSON.parse(raw)
    return obj && typeof obj === 'object' && !Array.isArray(obj) ? (obj as Record<string, unknown>) : undefined
  } catch {
    return undefined
  }
}

/** Validate `text` as JSON conforming to the (subset of) JSON Schema. */
function schemaValid(rawSchema: string, text: string): boolean {
  const schema = parseSchema(rawSchema)
  if (!schema) return false
  let parsed: unknown
  try {
    parsed = JSON.parse(extractJson(text))
  } catch {
    return false
  }
  return checkNode(parsed, schema)
}

/** Pull the first JSON object/array out of a text blob (model may wrap in code fences). */
function extractJson(text: string): string {
  const trimmed = text.trim()
  const fence = trimmed.match(/```(?:json)?\s*([\s\S]*?)```/)
  if (fence) return fence[1]!.trim()
  return trimmed
}

function checkNode(value: unknown, schema: Record<string, unknown> | undefined): boolean {
  const type = schema?.type
  if (type === 'object') {
    if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
    const record = value as Record<string, unknown>
    const required = schema?.required
    if (Array.isArray(required)) for (const r of required) if (!(r in record)) return false
    const properties = schema?.properties
    if (properties && typeof properties === 'object') {
      for (const [k, sub] of Object.entries(properties as Record<string, unknown>)) {
        if (k in record) {
          const subSchema = (sub as { type?: string }) ?? undefined
          if (subSchema?.type && !checkType(record[k], subSchema.type)) return false
        }
      }
    }
    return true
  }
  if (type === 'array') {
    return Array.isArray(value)
  }
  return true
}

/** Check a leaf value's primitive type. */
function checkType(value: unknown, type: string): boolean {
  switch (type) {
    case 'string':
      return typeof value === 'string'
    case 'number':
    case 'integer':
      return typeof value === 'number' && (type === 'integer' ? Number.isInteger(value) : true)
    case 'boolean':
      return typeof value === 'boolean'
    case 'null':
      return value === null
    default:
      return true
  }
}