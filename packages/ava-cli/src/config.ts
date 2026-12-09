/**
 * Runtime configuration & settings persistence.
 *
 * Mirrors the Rust `ava-cli` behavior: provider (base_url / model / api_key) and
 * session config are persisted to `<data_dir>/projects/<project-dir>/settings.json`
 * under the user's `.ava-ai` folder as per-project config.
 */
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

/** Persisted provider / model runtime settings. */
export interface SavedSettings {
  base_url?: string
  api_key?: string
  model?: string
  temperature?: number
}

export const DEFAULT_BASE_URL = 'http://127.0.0.1/v1'

function defaultDataDir(): string {
  const env = process.env.AVA_HOME
  if (env && env.trim()) return env
  const home = os.homedir() || '.'
  return path.join(home, '.ava-ai')
}

/** Canonicalize a workspace root so settings & transcript land in the same project dir (aligns with Rust). */
export function canonicalWorkspaceRoot(ws: string): string {
  try {
    return fs.realpathSync(ws)
  } catch {
    return path.resolve(ws)
  }
}

/** Deterministic 8-hex fingerprint of a path. */
function fingerprint(s: string): string {
  // Same FNV-1a 32-bit used by the Rust session store for stable cross-runtime names.
  let hash = 0x811c9dc5
  for (let i = 0; i < s.length; i++) {
    hash ^= s.charCodeAt(i)
    hash = (hash * 0x01000193) >>> 0
  }
  return hash.toString(16).padStart(8, '0')
}

/** `<basename>-<fingerprint>` project dir, matching the Rust store. */
export function projectDirFor(workspaceRoot: string): string {
  const canon = canonicalWorkspaceRoot(workspaceRoot)
  const base = path.basename(path.resolve(canon)) || 'root'
  return `${base}-${fingerprint(canon)}`
}

/** Resolve the settings.json path for a workspace under a data dir. */
export function settingsPathFor(dataDir: string, workspaceRoot: string): string {
  return path.join(dataDir, 'projects', projectDirFor(workspaceRoot), 'settings.json')
}

export function loadSettings(dataDir: string, workspaceRoot: string): SavedSettings {
  const p = settingsPathFor(dataDir, workspaceRoot)
  try {
    const raw = JSON.parse(fs.readFileSync(p, 'utf8')) as SavedSettings
    return { ...raw }
  } catch {
    return { base_url: DEFAULT_BASE_URL }
  }
}

export function saveSettings(dataDir: string, workspaceRoot: string, s: SavedSettings): void {
  const p = settingsPathFor(dataDir, workspaceRoot)
  fs.mkdirSync(path.dirname(p), { recursive: true })
  fs.writeFileSync(p, JSON.stringify(s, null, 2), 'utf8')
}

/** Fully-resolved CLI config after merging persisted settings. */
export interface CliConfig {
  baseUrl: string
  apiKey: string
  model: string
  workspace: string
  dataDir: string
  settings: SavedSettings
}

/** Build the effective config, merging explicit CLI values over persisted settings. */
export function resolveConfig(opts: {
  workspace?: string
  dataDir?: string
  baseUrl?: string
  apiKey?: string
  model?: string
  temperature?: number
}): CliConfig {
  const workspace = path.resolve(opts.workspace ?? process.cwd())
  const dataDir = opts.dataDir ? path.resolve(opts.dataDir) : defaultDataDir()
  const saved = loadSettings(dataDir, workspace)

  const baseUrl = opts.baseUrl ?? saved.base_url ?? DEFAULT_BASE_URL
  const apiKey = opts.apiKey ?? saved.api_key ?? ''
  // P2-d-3: no hardcoded fallback model — error explicitly when unset.
  const model = opts.model ?? saved.model ?? process.env.AVA_DEFAULT_MODEL
  if (!model || !model.trim()) {
    throw new Error(
      '未配置模型：请用 --model 指定，先在设置中保存默认模型，或设置环境变量 AVA_DEFAULT_MODEL',
    )
  }
  const temperature = opts.temperature ?? saved.temperature

  const settings: SavedSettings = { base_url: baseUrl, model, temperature, ...(apiKey ? { api_key: apiKey } : {}) }
  saveSettings(dataDir, workspace, settings)

  return { baseUrl, apiKey, model, workspace, dataDir, settings }
}