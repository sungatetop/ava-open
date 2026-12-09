// mention token 常量与工具函数。
//   - @Name(agent_id=ID)  —— 提及广场专家智能体（空格包裹的原子 token）
//   - /Skill              —— 调用技能（斜杠协议，与内置命令共用 `/` 触发）
//   - /Plugin:{pluginId[:skillName]} —— 调用插件 / 插件内单个技能
//   - #path / #"path with spaces"（尾随 / 表示目录）—— 文件/文件夹引用（对齐 dsh
//     grammar：纯文本随消息发送，不进 mentions 字段，模型经 system prompt 指引按需读取）
//   - #BrowserElement:{JSON} —— 内置浏览器拾取元素（JSON payload）
//   - 旧版 #Skill / #Plugin:{...} 正则保留，仅用于历史消息渲染兼容

/** @专家 token：@Name(agent_id=ID) */
export const MENTION_REGEX = /@([^(]+)\((agent_id)=([^)]+)\)/g;

/** 【旧版兼容】#技能 token：#Name（排除 `#Plugin:{...}` 与 `#BrowserElement:{...}`，仅历史消息渲染用） */
export const SKILL_REGEX = /#(?!(?:Plugin|BrowserElement):)([\w-]+)/g;

/** 【旧版兼容】#插件 token：#Plugin:{pluginId} 或 #Plugin:{pluginId:skillName}（仅历史消息渲染用） */
export const PLUGIN_REGEX = /#Plugin:\{([^}]+)\}/g;

/** 斜杠协议插件 token：/Plugin:{pluginId} 或 /Plugin:{pluginId:skillName}（行首或空白后） */
export const SLASH_PLUGIN_REGEX = /(?<!\S)\/Plugin:\{([^}]+)\}/g;

/** 斜杠协议技能 token：/name（行首或空白后；排除 Plugin 前缀避免吞并插件 token） */
export const SLASH_SKILL_REGEX = /(?<!\S)\/(?!Plugin[:{])([\w:-]+)/g;

/**
 * 内置斜杠命令（行首触发、chatStore 前端本地拦截执行，不随消息发送）。
 * 与 chatStore 的 /^\/(swarm|plan|goal)/ 拦截及 MessageInput 的 commandItems 保持一致；
 * 输入框 tokenize 依赖此表区分行首「命令 pill」与「技能 pill」（其余 /name 渲染为技能）。
 */
export const SLASH_COMMAND_NAMES = ["goal", "swarm", "plan", "compact"] as const;

/** 命令显示名：去掉 / 前缀并首字母大写（/goal → Goal）；仅展示层转换，协议数据不变。 */
export function commandDisplayName(name: string): string {
  const bare = name.replace(/^\//, "");
  return bare.charAt(0).toUpperCase() + bare.slice(1);
}

/**
 * 内置命令前缀命中：token 以某内置命令名开头（大小写不敏感）即返回规范命令名，否则 undefined。
 * 对齐 chatStore 拦截语义（/goal 按前缀命中，`/goalXxx` 也算 /goal + 余文），
 * 供输入框 tokenizer / 消息渲染 / mention 提取三层共用，避免 `/goalXxx` 被技能 token 整体吞并。
 */
export function matchBuiltinCommand(token: string): string | undefined {
  const lowered = token.toLowerCase();
  return (SLASH_COMMAND_NAMES as readonly string[]).find((n) => lowered.startsWith(n));
}

/** #文件引用 token：#path / #"path with spaces"（尾随 / 标记目录；引号形式支持空格路径） */
export const FILE_MENTION_REGEX = /#(?:"([^"]+)"|([^\s"#]+))(\/)?/g;

/** #浏览器元素 token 前缀：`#BrowserElement:{JSON}` */
export const BROWSER_ELEMENT_PREFIX = "#BrowserElement:";

/** #BrowserElement token 的 JSON payload 结构。 */
export interface BrowserElementPayload {
  tagName: string;
  selector: string;
  url: string;
  text?: string;
  xpath?: string;
  outerHTML?: string;
  innerText?: string;
}

/**
 * 序列化浏览器元素为 `#BrowserElement:{JSON}` token。
 * 键序固定（tagName/selector/url + 可选字段），保证与 DOM 序列化往返一致。
 */
export function serializeBrowserElementToken(payload: BrowserElementPayload): string {
  const ordered: BrowserElementPayload = {
    tagName: payload.tagName ?? "",
    selector: payload.selector ?? "",
    url: payload.url ?? "",
  };
  if (payload.xpath) ordered.xpath = payload.xpath;
  if (payload.text) ordered.text = payload.text;
  if (payload.outerHTML) ordered.outerHTML = payload.outerHTML;
  if (payload.innerText) ordered.innerText = payload.innerText;
  return `${BROWSER_ELEMENT_PREFIX}${JSON.stringify(ordered)}`;
}

export type BrowserElementSegment =
  | { kind: "text"; value: string }
  | { kind: "browser_element"; payload: BrowserElementPayload };

/**
 * 把文本按 `#BrowserElement:{JSON}` token 切分为分段。
 * 使用括号配平扫描（容忍 JSON 字符串值内部的 `}`、`} ` 等序列），
 * 相比朴素非贪婪匹配更稳健；JSON 解析失败时按普通文本处理。
 */
export function splitBrowserElementTokens(text: string): BrowserElementSegment[] {
  const out: BrowserElementSegment[] = [];
  let i = 0;
  while (i < text.length) {
    const start = text.indexOf(BROWSER_ELEMENT_PREFIX, i);
    if (start === -1) {
      out.push({ kind: "text", value: text.slice(i) });
      break;
    }
    if (start > i) out.push({ kind: "text", value: text.slice(i, start) });
    const braceStart = text.indexOf("{", start + BROWSER_ELEMENT_PREFIX.length);
    let end = -1;
    if (braceStart !== -1) {
      // 找配平的右花括号（跳过 JSON 字符串字面量与转义）。
      let depth = 0;
      let inStr = false;
      let esc = false;
      for (let j = braceStart; j < text.length; j++) {
        const ch = text[j];
        if (inStr) {
          if (esc) esc = false;
          else if (ch === "\\") esc = true;
          else if (ch === '"') inStr = false;
        } else if (ch === '"') {
          inStr = true;
        } else if (ch === "{") {
          depth++;
        } else if (ch === "}") {
          depth--;
          if (depth === 0) {
            end = j;
            break;
          }
        }
      }
    }
    if (end === -1) {
      // 无配平 JSON：整个剩余文本按普通文本处理。
      out.push({ kind: "text", value: text.slice(start) });
      break;
    }
    try {
      const payload = JSON.parse(text.slice(braceStart, end + 1)) as BrowserElementPayload;
      out.push({ kind: "browser_element", payload });
    } catch {
      out.push({ kind: "text", value: text.slice(start, end + 1) });
    }
    i = end + 1;
  }
  return out;
}

export type MentionType = "agent_id" | "skill" | "plugin";

export interface MentionData {
  name: string;
  type: MentionType;
  id: string;
}

export type PluginSegment =
  | { kind: "text"; value: string }
  | { kind: "plugin"; token: string; source: "slash" | "hash" };

/**
 * 把文本按插件 token（斜杠协议 `/Plugin:{...}` 优先，旧版 `#Plugin:{...}` 兼容）
 * 切分为分段。插件 token 含机器元数据（pluginId），渲染时必须整体 pill 化，
 * 避免 `:{...}` 泄漏为裸文本。
 */
export function splitPluginTokens(text: string): PluginSegment[] {
  const matches: { idx: number; len: number; token: string; source: "slash" | "hash" }[] = [];
  for (const m of text.matchAll(SLASH_PLUGIN_REGEX)) {
    matches.push({ idx: m.index ?? 0, len: m[0].length, token: m[1].trim(), source: "slash" });
  }
  for (const m of text.matchAll(PLUGIN_REGEX)) {
    matches.push({ idx: m.index ?? 0, len: m[0].length, token: m[1].trim(), source: "hash" });
  }
  matches.sort((a, b) => a.idx - b.idx);
  const out: PluginSegment[] = [];
  let last = 0;
  for (const m of matches) {
    if (m.idx < last) continue;
    if (m.idx > last) out.push({ kind: "text", value: text.slice(last, m.idx) });
    out.push({ kind: "plugin", token: m.token, source: m.source });
    last = m.idx + m.len;
  }
  if (last < text.length) out.push({ kind: "text", value: text.slice(last) });
  return out;
}

// ---- 文件/文件夹引用（对齐 dsh grammar）----

export interface FileMentionInfo {
  /** 引用的路径（相对工作区根，或主机绝对路径）。 */
  path: string;
  isDir: boolean;
}

/** 文件引用 token 显示名：按文件名（basename）展示，目录补尾随 `/`。 */
export function fileMentionBasename(path: string, isDir: boolean): string {
  const base = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  return isDir ? `${base}/` : base;
}

/**
 * 序列化文件引用 token（对齐 dsh `formatFileMention`）：目录追加尾随 `/`，
 * 含空格路径加引号；含引号/换行的非法路径返回 undefined。
 */
export function formatFileMention(path: string, isDir: boolean): string | undefined {
  const trimmed = path.trim();
  if (!trimmed || /["\r\n]/.test(trimmed)) return undefined;
  const body = isDir ? `${trimmed.replace(/\/+$/, "")}/` : trimmed;
  return /\s/.test(body) ? `#"${body}"` : `#${body}`;
}

/** 从 FILE_MENTION_REGEX 匹配结果解析路径与目录标记（引号形式尾随 `/` 在引号内）。 */
function parseFileMentionMatch(m: RegExpMatchArray): FileMentionInfo | null {
  if (m[1] !== undefined) {
    const isDir = m[1].endsWith("/");
    return { path: isDir ? m[1].slice(0, -1) : m[1], isDir };
  }
  if (m[2] !== undefined) return { path: m[2], isDir: m[3] === "/" };
  return null;
}

export type FileMentionSegment =
  | { kind: "text"; value: string }
  | { kind: "file_mention"; path: string; isDir: boolean; token: string };

/**
 * 把文本按 `#path` / `#"path with spaces"` 文件引用切分为分段（供消息渲染 pill 化）。
 * 渲染判定：引号形式必为文件引用；裸词仅当含路径特征（`/` 或 `.`）时按文件处理，
 * 纯 `#word` 留给旧版技能 token 渲染兼容。
 */
export function splitFileMentionTokens(text: string): FileMentionSegment[] {
  const out: FileMentionSegment[] = [];
  let last = 0;
  for (const m of text.matchAll(FILE_MENTION_REGEX)) {
    const info = parseFileMentionMatch(m);
    if (!info) continue;
    const pathLike = m[1] !== undefined || /[/\\]/.test(info.path) || info.path.includes(".");
    if (!pathLike) continue;
    const idx = m.index ?? 0;
    if (idx > last) out.push({ kind: "text", value: text.slice(last, idx) });
    out.push({ kind: "file_mention", path: info.path, isDir: info.isDir, token: m[0] });
    last = idx + m[0].length;
  }
  if (last < text.length) out.push({ kind: "text", value: text.slice(last) });
  return out;
}

/**
 * 从文本中提取所有 mention（@专家、/技能、/插件）。
 * - `/插件` 的 `id` 携带完整 token 内容（`pluginId` 或 `pluginId:skillName`），
 *   供后端解析插件 ID 与可选技能名。
 * - 文件引用（`#path`）**不进** mentions：以纯文本随消息发送，模型按需读取（对齐 dsh）。
 */
export function extractMentions(text: string): MentionData[] {
  const out: MentionData[] = [];
  const seen = new Set<string>();
  // 消息开头的内置斜杠命令（/goal /swarm /plan /compact）不是技能：判定与 chatStore
  // 命令拦截及输入框 tokenizer 对齐（trim 后行首命中命令名，前缀命中——/goalXxx 也算
  // /goal，同 chatStore /^\/goal\s*/ 拦截）。否则 `/goalAutoresearch` 会整体捕获为伪
  // skill mention，后端注入「用户本轮 mention 了技能」假 reminder，误导模型去技能目录
  // 查找不存在的技能（实测 /goal 紧跟目标文本时触发过）。
  const commandOffset = text.length - text.trimStart().length;
  const isBuiltinCommand = (id: string, index: number | undefined) =>
    index === commandOffset && matchBuiltinCommand(id) !== undefined;
  for (const m of text.matchAll(MENTION_REGEX)) {
    const id = m[3];
    const key = `agent:${id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ name: m[1].trim(), type: "agent_id", id });
  }
  for (const m of text.matchAll(SLASH_SKILL_REGEX)) {
    const id = m[1];
    if (isBuiltinCommand(id, m.index)) continue;
    const key = `skill:${id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ name: id, type: "skill", id });
  }
  for (const m of text.matchAll(SLASH_PLUGIN_REGEX)) {
    const id = m[1].trim();
    const key = `plugin:${id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ name: id, type: "plugin", id });
  }
  return out;
}

/** 校验 mention 的 id 是否在合法集合内；无效的 @ 回退为纯文本 @Name。 */
export function validateMentions(text: string, validIds: string[]): string {
  const valid = new Set(validIds);
  return text.replace(MENTION_REGEX, (full, name: string, _type: string, id: string) =>
    valid.has(id) ? full : `@${name.trim()}`,
  );
}
