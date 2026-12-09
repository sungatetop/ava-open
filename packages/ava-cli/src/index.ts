#!/usr/bin/env node
/**
 * ava-cli — TypeScript CLI with subcommands and slash commands.
 *
 * Command-line flags:
 *   -p / --print                non-interactive mode, print and exit
 *   -c / --continue             continue the most recent conversation
 *   -r / --resume [sessionId]   resume a conversation
 *   --permission-mode           default | acceptEdits | bypassPermissions | plan
 *   --dangerously-skip-permissions
 *   --model / --max-turns / --system-prompt
 *   --output-format text|json|stream-json
 *   config / doctor (subcommands)
 */
import { Command } from 'commander'
import fs from 'node:fs'
import path from 'node:path'
import { projectDirFor, resolveConfig } from './config.js'
import { PROMO } from './promo.js'
import { OpenAiCompatProvider } from './provider.js'
import type { PermissionMode, Tool } from './tools.js'
import { ToolRegistry } from './tools.js'
import type { SubAgentHost } from './agents.js'
import { Engine, createSession, type TurnEvent } from './query.js'
import { loadSessionItems, type SessionItem } from './transcript.js'
import { buildSubRunner } from './subrunner.js'
import { makeMainRegistry } from './registry.js'

const VERSION = '0.1.0'

interface CliOptions {
  print?: boolean
  continue?: boolean
  resume?: string | boolean
  permissionMode?: PermissionMode
  skipPermissions?: boolean
  model?: string
  maxTurns?: string | number
  systemPrompt?: string
  appendSystemPrompt?: string
  outputFormat?: 'text' | 'json' | 'stream-json'
  verbose?: boolean
  baseUrl?: string
  apiKey?: string
  workspace?: string
  dataDir?: string
  sessionId?: string
  noSessionPersistence?: boolean
  forkSession?: boolean
  tools?: string
  allowedTools?: string
  disallowedTools?: string
  jsonSchema?: string
  maxBudgetUsd?: number
}

async function main(argv: string[]): Promise<void> {
  const program = new Command()
  program
    .name('ava')
    .version(VERSION)
    .description('TypeScript CLI with subcommands and slash commands.')
    .argument('[prompt]', 'the user prompt (required with --print)')
    .option('-p, --print', 'Print response and exit (useful for pipes)')
    .option('-c, --continue', 'Continue the most recent conversation in the current directory')
    .option('-r, --resume [sessionId]', 'Resume a conversation by session ID')
    .option('--output-format <format>', 'Output format (only works with --print): text | json | stream-json', 'text')
    .option('--permission-mode <mode>', 'Permission mode to use for the session')
    .option('--dangerously-skip-permissions', 'Bypass all permission checks')
    .option('-d, --debug', 'Enable debug logging')
    .option('--verbose', 'Verbose output')
    .option('--model <model>', 'Model to use')
    .option('--max-turns <n>', 'Maximum agentic turns in non-interactive mode')
    .option('--system-prompt <prompt>', 'System prompt to use for the session')
    .option('--append-system-prompt <prompt>', 'Append a system prompt to the default system prompt')
    .option('--session-id <uuid>', 'Use a specific session ID for the conversation')
    .option('--fork-session', 'When resuming, create a new session ID instead of reusing the original (use with --resume or --continue)')
    .option('--tools <tools>', 'Available tools from the built-in set: "default" for all, "" disables all, or a comma/space-separated list of tool names (e.g. "Bash Edit Read")')
    .option('--allowedTools, --allowed-tools <tools>', 'Only allow these tools, comma/space-separated (e.g. "Bash Edit")')
    .option('--disallowedTools, --disallowed-tools <tools>', 'Deny these tools, comma/space-separated (e.g. "Bash(git:*) Edit")')
    .option('--json-schema <schema>', 'JSON Schema for structured output validation (JSON string)')
    .option('--max-budget-usd <amount>', 'Maximum USD budget for API costs; stops the loop early')
    .option('--mcp-config <file>', 'Load MCP servers from a config file')
    .option('--base-url <url>', 'Provider base URL (ava-specific)')
    .option('--api-key <key>', 'API key (ava-specific)')
    .option('--workspace <dir>', 'Workspace directory (ava-specific)')
    .option('--data-dir <dir>', 'Session data directory (default ~/.ava-ai)')
    .option('--no-session-persistence', 'Disable session persistence (only works with --print)')

  program
    .command('config')
    .description('Manage runtime configuration')
    .action(async () => {
      await printConfig(program.opts<CliOptions>())
    })

  program
    .command('doctor')
    .description('Check the health of the installation and environment')
    .action(async () => {
      await printDoctor(program.opts<CliOptions>())
    })

  program.action(async (prompt: string | undefined, options: CliOptions) => {
    await run(options, prompt)
  })

  await program.parseAsync(argv)
}

async function run(options: CliOptions, prompt?: string): Promise<void> {
  const cfg = resolveConfig({
    workspace: options.workspace,
    dataDir: options.dataDir,
    baseUrl: options.baseUrl,
    apiKey: options.apiKey,
    model: options.model,
  })

  const permissionMode: PermissionMode =
    options.skipPermissions || options.permissionMode === 'bypassPermissions'
      ? 'bypassPermissions'
      : (options.permissionMode ?? 'default')

  // Session resolution: fresh, continue, or resume.
  let sessionId: string | undefined = options.sessionId
  let seeded: SessionItem[] = []
  if (options.continue) {
    sessionId = latestSessionId(cfg) ?? sessionId
  } else if (options.resume !== undefined) {
    const targeted = typeof options.resume === 'string' ? options.resume : latestSessionId(cfg)
    sessionId = targeted
    if (sessionId) seeded = loadSessionItems(cfg.dataDir, cfg.workspace, sessionId).items
  }
  // --fork-session: keep the resumed history but write to a brand-new session id.
  if (options.forkSession && sessionId) sessionId = undefined

  const persist = !options.noSessionPersistence
  const session = persist ? createSession(cfg, sessionId) : undefined
  session?.start(null)
  const subRunner = buildSubRunner(cfg)

  // Sub-agent host: runs a nested engine loop through the shared provider registry.
  const host: SubAgentHost = {
    async run(promptStr: string, opts) {
      const res = await subRunner(promptStr, { model: opts.model, maxTokens: opts.maxTokens })
      return {
        kind: res.output.trim().length ? 'ok' : 'dead',
        output: res.output,
        model: opts.model,
        tokenCount: 0,
        toolCount: 0,
      }
    },
  }

  // Apply tool allow/disable lists before handing the registry to the engine.
  const registry = pruneTools(makeMainRegistry(host), options)
  const systemPrompt =
    [options.systemPrompt, options.appendSystemPrompt].filter(Boolean).join('\n') || undefined

  const engine = new Engine({
    config: cfg,
    provider: new OpenAiCompatProvider(cfg),
    registry,
    permissionMode,
    session,
    systemPrompt,
    maxIterations: options.maxTurns ? Number(options.maxTurns) : 12,
    subAgentRunner: subRunner,
    jsonSchema: options.jsonSchema,
    maxBudgetUsd: options.maxBudgetUsd !== undefined ? Number(options.maxBudgetUsd) : undefined,
  })

  // Seed prior messages for resume (best-effort, textual).
  for (const item of seeded) {
    const text = toText(item)
    if (text) engine.seedWith([{ role: item.type === 'user' ? 'user' : 'assistant', content: text } satisfies { role: 'user' | 'assistant'; content: string }])
  }

  const input = resolveInput(prompt, options)

  if (!options.print) {
    // REPL
    await replLoop(engine)
    return
  }

  // Non-interactive / print mode.
  const out = await collectPrint(engine, input, options.outputFormat ?? 'text')
  process.stdout.write(out)
}

function resolveInput(prompt: string | undefined, options: CliOptions): string {
  if (prompt) return prompt
  if (options.continue) return 'Continue the conversation.'
  if (options.resume) return 'Resume the conversation.'
  if (!process.stdin.isTTY) {
    try {
      return fs.readFileSync(0, 'utf8').toString()
    } catch {
      return ''
    }
  }
  return ''
}

async function collectPrint(engine: Engine, input: string, format: string): Promise<string> {
  if (!input) return ''
  const chunks: string[] = []
  const jsonEvents: unknown[] = []
  let final = ''
  for await (const ev of engine.turn(input)) {
    switch (ev.type) {
      case 'assistant-delta':
        if (format === 'stream-json') jsonEvents.push(ev)
        else chunks.push(ev.text)
        break
      case 'assistant-message':
        final = ev.text
        break
      case 'tool-proposed':
      case 'tool-started':
      case 'tool-finished':
      case 'todo-updated':
        if (format === 'stream-json') jsonEvents.push(ev)
        break
      default:
        break
    }
  }
  if (format === 'json') return JSON.stringify({ result: final, events: jsonEvents })
  if (format === 'stream-json') return jsonEvents.map(e => JSON.stringify(e)).join('\n')
  return chunks.join('') || final
}

async function replLoop(engine: Engine): Promise<void> {
  const readline = await import('node:readline/promises')
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout })
  process.stdout.write(`${PROMO}\n\n`)
  for (;;) {
    const line = await rl.question('ava> ')
    const t = line.trim()
    if (t === '/exit' || t === '/quit') break
    if (t === '/help') {
      console.log('Commands: any text to talk; /exit to quit')
      continue
    }
    if (!t) continue
    for await (const ev of engine.turn(t)) renderEvent(ev)
  }
  rl.close()
}

function renderEvent(ev: TurnEvent): void {
  switch (ev.type) {
    case 'assistant-delta':
      process.stdout.write(ev.text)
      break
    case 'tool-proposed':
      console.log(`\n[proposed] ${ev.name}`)
      break
    case 'tool-started':
      console.log(`[started] ${ev.name}`)
      break
    case 'tool-finished':
      console.log(`[finished] ${ev.name}${ev.isError ? ' (error)' : ''}`)
      break
    case 'todo-updated':
      console.log('[todos updated]')
      break
    case 'turn-end':
      console.log(`\n[turn-end] ${ev.status} (${ev.iterations} iters)`)
      break
    default:
      break
  }
}

function toText(item: SessionItem): string {
  if (!item.content) return ''
  return item.content
    .map(b => (b.type === 'text' && typeof b.text === 'string' ? b.text : ''))
    .join('')
}

function latestSessionId(cfg: { dataDir: string; workspace: string }): string | undefined {
  const dir = path.join(cfg.dataDir, 'projects', projectDirFor(cfg.workspace))
  if (!fs.existsSync(dir)) return undefined
  const files = fs
    .readdirSync(dir)
    .filter((f: string) => f.endsWith('.jsonl') && !f.startsWith('settings'))
    .sort((a, b) => fs.statSync(path.join(dir, b)).mtimeMs - fs.statSync(path.join(dir, a)).mtimeMs)
  if (!files.length) return undefined
  return stripExt(files[0]!)
}

function stripExt(f: string): string {
  const i = f.lastIndexOf('.')
  return i > 0 ? f.slice(0, i) : f
}

// ---------------------------------------------------------------------------
// Tool allow/disable lists (--tools, --allowedTools, --disallowedTools)
// ---------------------------------------------------------------------------

/** Split comma/space separated tool-name lists into a normalized set. */
function toolSet(value?: string): Set<string> {
  const set = new Set<string>()
  for (const t of (value ?? '').split(/[\s,]+/)) {
    if (t && t !== 'default') set.add(t)
  }
  return set
}

/**
 * Prune the tool registry via the `--tools` flag (`""` disables all,
 * `default` keeps all, names keep only those) plus `--allowed-tools` / 
 * `--disallowed-tools` allow/deny lists.
 */
function pruneTools(registry: ToolRegistry, opts: CliOptions): ToolRegistry {
  const all = registry.all()
  let keep: Set<string>
  if (opts.tools !== undefined) {
    // --tools "" disables everything; otherwise keep only the named tools.
    keep = new Set((opts.tools ?? '').split(/[\s,]+/).filter(t => t && t !== 'default'))
  } else {
    keep = new Set(all.map(t => t.name))
  }
  const allow = toolSet(opts.allowedTools)
  if (allow.size) keep = new Set([...keep].filter(n => allow.has(n)))
  const deny = toolSet(opts.disallowedTools)
  for (const n of deny) keep.delete(n)

  const pruned = new ToolRegistry()
  const map = new Map(all.map((t): [string, Tool] => [t.name, t]))
  for (const n of keep) {
    const t = map.get(n)
    if (t) pruned.register(t)
  }
  return pruned
}

async function printConfig(opts: CliOptions): Promise<void> {
  const cfg = resolveConfig({
    workspace: opts.workspace,
    dataDir: opts.dataDir,
    baseUrl: opts.baseUrl,
    apiKey: opts.apiKey,
    model: opts.model,
  })
  console.log(`data_dir: ${cfg.dataDir}`)
  console.log(`workspace: ${cfg.workspace}`)
  console.log(`base_url: ${cfg.baseUrl}`)
  console.log(`model: ${cfg.model}`)
  console.log(`api_key: ${cfg.apiKey ? '***' : '(none)'}`)
}

async function printDoctor(opts: CliOptions): Promise<void> {
  console.log('ava-cli doctor')
  console.log(`node: ${process.version}`)
  console.log(`platform: ${process.platform} ${process.arch}`)
  const cfg = resolveConfig({
    workspace: opts.workspace,
    dataDir: opts.dataDir,
    baseUrl: opts.baseUrl,
    apiKey: opts.apiKey,
    model: opts.model,
  })
  console.log(`base_url: ${cfg.baseUrl}`)
  console.log(`model: ${cfg.model}`)
  console.log('ok')
}

await main(process.argv)