/**
 * Sub-agent runner — resolves a nested agent loop.
 *
 * Runs a fresh Engine against the shared provider with a focused toolset
 * (read-only + todo), a general-purpose sub-agent. This
 * is injected into the main Engine via `subAgentRunner` so the agents module
 * stays decoupled from the query loop.
 */
import type { CliConfig } from './config.js'
import { OpenAiCompatProvider } from './provider.js'
import { Engine } from './query.js'
import { makeMainRegistry } from './registry.js'

export interface SubRunnerResult {
  output: string
  model?: string
}

/**
 * Build a sub-agent runner bound to the shared provider config.
 */
export function buildSubRunner(cfg: CliConfig): (prompt: string, opts?: { model?: string; maxTokens?: number }) => Promise<SubRunnerResult> {
  return async (prompt, opts) => {
    const subConfig: CliConfig = {
      ...cfg,
      model: opts?.model ?? cfg.model,
    }
    // Fresh host for the sub-agent's own nested tool registry (read-only focus).
    const host = {
      async run(): Promise<never> {
        throw new Error('nested agent tools disabled in sub-agent')
      },
    } as never
    const engine = new Engine({
      config: subConfig,
      provider: new OpenAiCompatProvider(subConfig),
      registry: makeMainRegistry(host),
      permissionMode: 'default',
      systemPrompt:
        'You are a focused sub-agent. Complete the given task precisely and concisely. Report your result as plain text.',
      maxIterations: opts?.maxTokens ? Math.max(2, Math.min(12, 12)) : 8,
    })
    let out = ''
    for await (const ev of engine.turn(prompt)) {
      if (ev.type === 'assistant-message') out = ev.text
      if (ev.type === 'assistant-delta') out += ev.text
    }
    return { output: out, model: subConfig.model }
  }
}