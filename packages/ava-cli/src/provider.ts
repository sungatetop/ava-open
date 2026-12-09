/**
 * Provider client — OpenAI-compatible streaming chat completions over SSE.
 * Mirrors the Rust `ava-providers` openai_compat client.
 */
import type { CliConfig } from './config.js'

export type Role = 'system' | 'user' | 'assistant' | 'tool'

export interface ContentBlock {
  type: 'text' | 'tool_use' | 'tool_result'
  text?: string
  id?: string
  name?: string
  input?: unknown
  tool_use_id?: string
  is_error?: boolean
}

export interface Message {
  role: Role
  content: string | ContentBlock[]
  name?: string
}

export interface ToolSchema {
  name: string
  description: string
  input_schema: unknown
}

/** Streamed event from the provider (normalized across provider response shapes). */
export type StreamEvent =
  | { type: 'delta'; text: string }
  | { type: 'tool_use'; id: string; name: string; input: unknown }
  | { type: 'done'; stopReason: string; usage?: { input_tokens?: number; output_tokens?: number } }

export interface ChatOptions {
  messages: Message[]
  tools?: ToolSchema[]
  model: string
  temperature?: number
  maxTokens?: number
  signal?: AbortSignal
}

export interface Provider {
  streamChat(opts: ChatOptions): AsyncGenerator<StreamEvent>
}

/**
 * OpenAI-compatible chat completions provider.
 * Streams via `POST {base}/chat/completions` with SSE, translating the
 * `choices[].delta` deltas into normalized StreamEvents.
 */
export class OpenAiCompatProvider implements Provider {
  constructor(private readonly cfg: CliConfig) {}

  async *streamChat(opts: ChatOptions): AsyncGenerator<StreamEvent> {
    const url = `${this.cfg.baseUrl.replace(/\/+$/, '')}/chat/completions`
    const payload: Record<string, unknown> = {
      model: opts.model,
      messages: opts.messages,
      stream: true,
      stream_options: { include_usage: true },
    }
    if (opts.tools && opts.tools.length)
      payload.tools = opts.tools.map(t => ({
        type: 'function',
        function: { name: t.name, description: t.description, parameters: t.input_schema },
      }))
    if (opts.temperature !== undefined) payload.temperature = opts.temperature
    if (opts.maxTokens !== undefined) payload.max_tokens = opts.maxTokens

    const res = await fetch(url, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(this.cfg.apiKey ? { authorization: `Bearer ${this.cfg.apiKey}` } : {}),
      },
      body: JSON.stringify(payload),
      signal: opts.signal,
    })
    if (!res.ok || !res.body) {
      const bodyTxt = await res.text().catch(() => '')
      throw new Error(`provider error ${res.status}: ${bodyTxt.slice(0, 500)}`)
    }

    const reader = res.body.getReader()
    const decoder = new TextDecoder()
    let buffer = ''

    // Accumulate incoming tool_use across deltas within a chunk.
    let currentTool: { id: string; name: string; input: string } | null = null

    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      buffer += decoder.decode(value, { stream: true })

      const lines = buffer.split('\n')
      buffer = lines.pop() ?? ''

      for (const line of lines) {
        const trimmed = line.trim()
        if (!trimmed.startsWith('data:')) continue
        const data = trimmed.slice(5).trim()
        if (data === '[DONE]') {
          yield { type: 'done', stopReason: 'end_turn' }
          return
        }
        try {
          const chunk = JSON.parse(data)
          const choice = chunk.choices?.[0]
          if (!choice) continue
          const delta = choice.delta ?? {}
          if (typeof delta.content === 'string' && delta.content.length) {
            yield { type: 'delta', text: delta.content }
          }
          if (delta.tool_calls && Array.isArray(delta.tool_calls)) {
            for (const tc of delta.tool_calls) {
              if (tc.id || (tc.function && tc.function.name)) {
                if (currentTool && currentTool.name) {
                  // flush prior tool
                  yield* emitTool(currentTool)
                }
                currentTool = {
                  id: tc.id ?? `call_${Math.random().toString(36).slice(2, 10)}`,
                  name: tc.function?.name ?? '',
                  input: tc.function?.arguments ?? '',
                }
              } else if (currentTool && tc.function && typeof tc.function.arguments === 'string') {
                currentTool.input += tc.function.arguments
              }
            }
          }
          const finish = choice.finish_reason
          if (finish) {
            if (currentTool && currentTool.name) yield* emitTool(currentTool)
            yield { type: 'done', stopReason: finish }
            return
          }
          void chunk
        } catch {
          // partial JSON in the middle of a line; skip
        }
      }
    }

    if (currentTool && currentTool.name) yield* emitTool(currentTool)
    yield { type: 'done', stopReason: 'end_turn' }
  }
}

function* emitTool(tool: { id: string; name: string; input: string }): Generator<StreamEvent> {
  let input: unknown
  try {
    input = JSON.parse(tool.input || '{}')
  } catch {
    input = { raw: tool.input }
  }
  yield { type: 'tool_use', id: tool.id, name: tool.name, input }
}