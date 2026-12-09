/**
 * Session transcript persistence in JSONL.
 *
 * Aligns with the Rust `ava-transcript`: one JSON object per line with a
 * `type` field (`user` / `assistant` / `result`) plus a `uuid`/`parentUuid`
 * lineage, and content blocks (`text` / `thinking` / `tool_use` / `tool_result`).
 * Append-only, stored under `<data_dir>/projects/<project-dir>/<sessionId>.jsonl`.
 */
import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import type { ContentBlock, Message } from './provider.js'
import { projectDirFor } from './config.js'

export type SessionItemType = 'user' | 'assistant' | 'result'

export interface SessionItem {
  type: SessionItemType
  uuid: string
  parentUuid: string | null
  message?: unknown
  content?: ContentBlock[]
  isMeta?: boolean
  output?: { type: string }
  usage?: { input_tokens?: number; output_tokens?: number }
}

export interface NewSessionId {
  sessionId: string
}

export abstract class AbstractSession {
  abstract get sessionId(): string
  abstract get filePath(): string
  abstract start(parentUuid: string | null): NewSessionId | undefined
  abstract append(item: SessionItem): void
  abstract list(lastNumMessageIds: number): SessionItem[]
  abstract messageLength(): number
  abstract get totalSize(): number
}

/** In-memory session that persists each append to JSONL. */
export class FileSession extends AbstractSession {
  readonly sessionId: string
  readonly filePath: string
  private readonly items: SessionItem[] = []
  private parentUuid: string | null = null

  constructor(dataDir: string, workspaceRoot: string, sessionId?: string) {
    super()
    const project = projectDirFor(workspaceRoot)
    this.sessionId = sessionId ?? generateSessionId()
    this.filePath = path.join(dataDir, 'projects', project, `${this.sessionId}.jsonl`)
  }

  start(parentUuid: string | null): NewSessionId | undefined {
    this.parentUuid = parentUuid
    fs.mkdirSync(path.dirname(this.filePath), { recursive: true })
    return { sessionId: this.sessionId }
  }

  append(item: SessionItem): void {
    this.items.push(item)
    fs.mkdirSync(path.dirname(this.filePath), { recursive: true })
    fs.appendFileSync(this.filePath, JSON.stringify(item) + '\n', 'utf8')
  }

  list(lastNumMessageIds: number): SessionItem[] {
    if (lastNumMessageIds <= 0) return [...this.items]
    return this.items.slice(-lastNumMessageIds)
  }

  messageLength(): number {
    return this.items.length
  }

  get totalSize(): number {
    try {
      return fs.statSync(this.filePath).size
    } catch {
      return 0
    }
  }
}

/** Load an existing session from disk; returns items plus the last parentUuid. */
export function loadSessionItems(dataDir: string, workspaceRoot: string, sessionId: string): {
  items: SessionItem[]
} {
  const project = projectDirFor(workspaceRoot)
  const p = path.join(dataDir, 'projects', project, `${sessionId}.jsonl`)
  const items: SessionItem[] = []
  if (fs.existsSync(p)) {
    const lines = fs.readFileSync(p, 'utf8').split('\n')
    for (const line of lines) {
      if (!line.trim()) continue
      try {
        items.push(JSON.parse(line))
      } catch {
        // skip malformed line
      }
    }
  }
  return { items }
}

export function generateSessionId(): string {
  const n = crypto.randomBytes(4).readUInt32BE(0)
  let id = '0x' + n.toString(16).padStart(8, '0') + '-'
  id += '00000000'
  return id
}

export function uuid(): string {
  return crypto.randomUUID()
}

/** Build a `tool_result` content block from a tool output. */
export function toolResultBlock(toolUseId: string, content: string, isError = false): ContentBlock {
  return { type: 'tool_result', tool_use_id: toolUseId, text: content, is_error: isError }
}

/** Build a `tool_use` content block. */
export function toolUseBlock(id: string, name: string, input: unknown): ContentBlock {
  return { type: 'tool_use', id, name, input }
}

/** Convert messages to user/assistant content blocks. */
export function toBlocks(messages: Message[]): { user: SessionItem[]; assistant: SessionItem[] } {
  const user: SessionItem[] = []
  const assistant: SessionItem[] = []
  let cursor: string | null = null
  for (const m of messages) {
    const id = uuid()
    if (m.role === 'user' || m.role === 'tool') {
      user.push({ type: 'user', uuid: id, parentUuid: cursor, content: toContentBlocks(m) })
    } else {
      assistant.push({ type: 'assistant', uuid: id, parentUuid: cursor, content: toContentBlocks(m) })
    }
    cursor = id
  }
  return { user, assistant }
}

function toContentBlocks(m: Message): ContentBlock[] {
  if (typeof m.content === 'string') {
    return [{ type: 'text', text: m.content }]
  }
  return m.content
}