/**
 * Tool system abstraction.
 * A tool declares a name/description/input_schema and executes to return a
 * text result. Tools are gated via a PermissionEngine before execution.
 */
import fs from 'node:fs'
import path from 'node:path'
import { execFileSync, spawn } from 'node:child_process'

export interface ToolSchema {
  name: string
  description: string
  input_schema: Record<string, unknown>
}

export interface ToolCall {
  id: string
  name: string
  input: Record<string, unknown>
}

export interface ToolResult {
  content: string
  isError: boolean
}

export interface ToolContext {
  workspace: string
  cwd: string
  signal?: AbortSignal
}

export interface Tool<ListInput = any> {
  name: string
  description: string
  input_schema: Record<string, unknown>
  schema(): ToolSchema
  call(input: any, ctx: ToolContext): Promise<ToolResult>
}

/** Base class that derives schema() from static metadata. */
export abstract class BuiltinTool implements Tool {
  abstract name: string
  abstract description: string
  abstract input_schema: Record<string, unknown>
  schema(): ToolSchema {
    return {
      name: this.name,
      description: this.description,
      input_schema: this.input_schema,
    }
  }
  abstract call(input: any, ctx: ToolContext): Promise<ToolResult>
}

/** Wrap an arbitrary Tool as a schema provider. */
export function toolSchema(t: Tool): ToolSchema {
  return { name: t.name, description: t.description, input_schema: t.input_schema }
}

// ---------------------------------------------------------------------------
// Permission engine (permission modes)
// ---------------------------------------------------------------------------

export interface PermissionEngine {
  evaluate(toolName: string, input: unknown): { allowed: boolean; needsApproval: boolean }
}

/** PermissionMode: default | acceptEdits | bypassPermissions | plan. */
export type PermissionMode =
  | 'default'
  | 'acceptEdits'
  | 'bypassPermissions'
  | 'plan'

export function makePermissionEngine(mode: PermissionMode): PermissionEngine {
  return {
    evaluate(toolName: string) {
      if (mode === 'bypassPermissions') return { allowed: true, needsApproval: false }
      // Read-only tools always allowed; mutations require approval depending on mode.
      const readonly = new Set(['Read', 'Glob', 'Grep', 'TodoWrite', 'Task', 'AgentTool'])
      if (readonly.has(toolName)) return { allowed: true, needsApproval: false }
      if (mode === 'acceptEdits') return { allowed: true, needsApproval: false }
      return { allowed: true, needsApproval: true }
    },
  }
}

// ---------------------------------------------------------------------------
// Tool registry
// ---------------------------------------------------------------------------

export class ToolRegistry {
  private readonly tools = new Map<string, Tool>()

  register(tool: Tool): this {
    this.tools.set(tool.name, tool)
    return this
  }

  get(name: string): Tool | undefined {
    return this.tools.get(name)
  }

  all(): Tool[] {
    return [...this.tools.values()]
  }

  schemas(): ToolSchema[] {
    return this.all().map(t => t.schema())
  }
}

// ---------------------------------------------------------------------------
// Builtin tools
// ---------------------------------------------------------------------------

export class ReadTool extends BuiltinTool {
  name = 'Read'
  description = 'Read a file from the filesystem.'
  input_schema = {
    type: 'object',
    properties: { file_path: { type: 'string' }, offset: { type: 'number' }, limit: { type: 'number' } },
    required: ['file_path'],
  }
  async call(input: { file_path: string; offset?: number; limit?: number }, ctx: ToolContext): Promise<ToolResult> {
    const p = resolvePath(ctx, input.file_path)
    const buf = fs.readFileSync(p, 'utf8')
    const lines = buf.split('\n')
    const off = (input.offset ?? 1) - 1
    const lim = input.limit ?? lines.length
    const slice = lines.slice(off, off + lim)
    return { content: slice.join('\n'), isError: false }
  }
}

export class WriteTool extends BuiltinTool {
  name = 'Write'
  description = 'Write a new file or overwrite an existing one.'
  input_schema = {
    type: 'object',
    properties: { file_path: { type: 'string' }, content: { type: 'string' } },
    required: ['file_path', 'content'],
  }
  async call(input: { file_path: string; content: string }, ctx: ToolContext): Promise<ToolResult> {
    const p = resolvePath(ctx, input.file_path)
    fs.mkdirSync(path.dirname(p), { recursive: true })
    fs.writeFileSync(p, input.content, 'utf8')
    return { content: `Wrote ${input.content.length} bytes to ${input.file_path}`, isError: false }
  }
}

export class GlobTool extends BuiltinTool {
  name = 'Glob'
  description = 'Find files matching a glob pattern.'
  input_schema = {
    type: 'object',
    properties: { pattern: { type: 'string' }, path: { type: 'string' } },
    required: ['pattern'],
  }
  async call(input: { pattern: string; path?: string }, ctx: ToolContext): Promise<ToolResult> {
    const base = resolvePath(ctx, input.path ?? '.')
    const pattern = input.pattern
    const out: string[] = []
    walk(base, pattern, out, ctx)
    return { content: out.slice(0, 200).join('\n') || '(no matches)', isError: false }
  }
}

function walk(dir: string, pattern: string, out: string[], ctx: ToolContext): void {
  let entries: fs.Dirent[]
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true })
  } catch {
    return
  }
  for (const e of entries) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) {
      if (p.includes('node_modules') || p.includes('.git')) continue
      walk(p, pattern, out, ctx)
    } else if (e.isFile() && matchGlob(e.name, pattern)) {
      out.push(p.substring(ctx.workspace.length).replace(/^[\\/]/, '') || p)
    }
  }
}

function matchGlob(name: string, pattern: string): boolean {
  const escaped = pattern
    .replace(/[.+^${}()|[\]\\]/g, '\\$&')
    .replace(/\*\*/g, '___dblstar___')
    .replace(/\*/g, '[^/\\\\]*')
    .replace(/___dblstar___/g, '.*')
  return new RegExp(`^${escaped}$`).test(name)
}

export class GrepTool extends BuiltinTool {
  name = 'Grep'
  description = 'Search file contents with a regex.'
  input_schema = {
    type: 'object',
    properties: { pattern: { type: 'string' }, path: { type: 'string' }, glob: { type: 'string' } },
    required: ['pattern'],
  }
  async call(input: { pattern: string; path?: string; glob?: string }, ctx: ToolContext): Promise<ToolResult> {
    const base = resolvePath(ctx, input.path ?? '.')
    const re = new RegExp(input.pattern)
    const hits: string[] = []
    grepWalk(base, re, input.glob, hits, ctx)
    return { content: hits.slice(0, 100).join('\n') || '(no matches)', isError: false }
  }
}

function grepWalk(dir: string, re: RegExp, glob: string | undefined, hits: string[], ctx: ToolContext): void {
  let entries: fs.Dirent[]
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true })
  } catch {
    return
  }
  for (const e of entries) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) {
      if (p.includes('node_modules') || p.includes('.git')) continue
      grepWalk(p, re, glob, hits, ctx)
    } else if (e.isFile() && (!glob || matchGlob(e.name, glob))) {
      try {
        const lines = fs.readFileSync(p, 'utf8').split('\n')
        lines.forEach((line, i) => {
          if (re.test(line)) hits.push(`${p.replace(ctx.workspace, '')}:${i + 1}:${line.trim().slice(0, 120)}`)
        })
      } catch {
        // skip binary/unreadable
      }
    }
  }
}

export class BashTool extends BuiltinTool {
  name = 'Bash'
  description = 'Run a shell command and capture its output.'
  input_schema = {
    type: 'object',
    properties: { command: { type: 'string' }, timeout: { type: 'number' } },
    required: ['command'],
  }
  async call(input: { command: string; timeout?: number }, ctx: ToolContext): Promise<ToolResult> {
    const shell = process.platform === 'win32' ? 'powershell.exe' : 'bash'
    return new Promise(resolve => {
      const child = spawn(shell, [process.platform === 'win32' ? '-Command' : '-c', input.command], {
        cwd: ctx.cwd,
        timeout: input.timeout ?? 30_000,
      })
      let out = ''
      let err = ''
      child.stdout.on('data', d => (out += d))
      child.stderr.on('data', d => (err += d))
      child.on('close', code => {
        const combined = [out, err].join('\n').trim()
        resolve({ content: combined || `(exit ${code})`, isError: code !== 0 })
      })
      child.on('error', e => resolve({ content: `spawn failed: ${e.message}`, isError: true }))
    })
  }
}

// ---------------------------------------------------------------------------

function resolvePath(ctx: ToolContext, p: string): string {
  return path.isAbsolute(p) ? p : path.resolve(ctx.cwd, p)
}

/** Register all builtin tools using a shared default permission engine. */
export function registerBuiltinTools(registry: ToolRegistry): ToolRegistry {
  registry
    .register(new ReadTool())
    .register(new WriteTool())
    .register(new GlobTool())
    .register(new GrepTool())
    .register(new BashTool())
  return registry
}

// eslint-disable-next-line @typescript-eslint/no-unused-vars
function unusedExec(): never {
  // placeholder to keep import referenced for tree-shaking clarity
  throw new Error('not used')
}
const _keep = execFileSync
void _keep