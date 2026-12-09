// 会话工作面板数据派生工具（纯函数）。
// 从当前会话的 messages 实时派生四类信息：todo（来自 chatStore.todos，不在此派生）、
// 访问链接、访问的文件、产物（会话级多轮 Present 显式交付汇总，与本轮交付卡片同口径）。
// 仅统计主 Agent 直接执行的工具操作，过滤子智能体消息。
import { Message } from "../types/chat";
import { NAVIGATION_TOOLS, FILE_TOOLS } from "../constants/toolNames";
import { SessionArtifact, sessionArtifactFromPath } from "./artifactExtractor";
import type { TurnDeliverables } from "../types/deliverables";
import { extractSessionPresented } from "./deliverables";

/** 访问链接条目：URL + 访问次数（按 URL 归一化去重计数）。 */
export interface WorkLink {
  url: string;
  count: number;
}

/** 访问的文件条目：路径 + 文件名 + 关联工具名。 */
export interface WorkFile {
  path: string;
  name: string;
  toolName?: string;
}

export interface SessionWorkData {
  links: WorkLink[];
  files: WorkFile[];
  generated: SessionArtifact[];
}

/** 从工具参数中提取 URL（优先 url 字段）。 */
function urlFromArgs(args?: Record<string, unknown>): string | null {
  if (!args) return null;
  const raw = args["url"] ?? args["target"] ?? args["destination"];
  if (typeof raw !== "string" || !raw.trim()) return null;
  const url = raw.trim();
  return /^(https?:\/\/|data:|blob:|file:)/i.test(url) ? url : null;
}

/** 从工具参数中提取文件路径（优先 path 字段）。 */
function pathFromArgs(args?: Record<string, unknown>): string | null {
  if (!args) return null;
  const raw = args["path"] ?? args["file_path"] ?? args["old_path"] ?? args["new_path"] ?? args["directory"];
  if (typeof raw !== "string" || !raw.trim()) return null;
  return raw.trim();
}

/** 归一化 URL 用于去重（小写、去尾部斜杠与锚点）。 */
function normalizeUrl(url: string): string {
  return url
    .replace(/\/+$/, "")
    .replace(/#.*$/, "")
    .trim()
    .toLowerCase();
}

function fileName(path: string): string {
  const clean = path.split(/[\\/]/).pop() || path;
  return clean;
}

/** 仅保留主 Agent 的工具消息（过滤子智能体分支）。 */
function mainAgentToolMessages(messages: Message[]): Message[] {
  return messages.filter(
    (m) => m.role === "tool" && !m.subagent && !m.question && m.toolName !== "TodoWrite" && m.toolName !== "AskUserQuestion",
  );
}

/**
 * 从会话消息派生工作面板数据。
 * - links：导航类工具 args 中的 URL，按归一化去重并计数；
 * - files：文件类工具 args 中的路径，按路径去重保留顺序；
 * - generated：会话级多轮「Present 显式交付」汇总（live 轮登记 ∪ transcript 重放，
 *   同路径 live 为准）——与本轮交付卡片同口径；WriteFile/EditFile 等中间产物不列示。
 */
export function extractSessionWork(
  messages: Message[],
  liveTurnDeliverables?: Record<string, TurnDeliverables>,
): SessionWorkData {
  const toolMessages = mainAgentToolMessages(messages);

  const links: WorkLink[] = [];
  const linkIndex = new Map<string, number>();

  const files: WorkFile[] = [];
  const fileSeen = new Set<string>();

  for (const m of toolMessages) {
    const toolName = m.toolName || "";
    // 访问链接
    if (NAVIGATION_TOOLS.has(toolName)) {
      const url = urlFromArgs(m.toolArgs);
      if (url) {
        const key = normalizeUrl(url);
        const existing = linkIndex.get(key);
        if (existing !== undefined) {
          links[existing] = { ...links[existing], count: links[existing].count + 1 };
        } else {
          linkIndex.set(key, links.length);
          links.push({ url, count: 1 });
        }
      }
    }
    // 访问的文件
    if (FILE_TOOLS.has(toolName)) {
      const path = pathFromArgs(m.toolArgs);
      if (path && path !== "." && path !== ".." && !fileSeen.has(path)) {
        fileSeen.add(path);
        files.push({ path, name: fileName(path), toolName });
      }
    }
  }

  // 生成的文件（产物区）：会话级多轮 Present 显式交付汇总，按路径启发式构造
  // 产物对象（打开走 Canvas / 缩略图），与本轮交付卡片同口径。
  const generated = extractSessionPresented(messages, liveTurnDeliverables)
    .map((f) => sessionArtifactFromPath(f.path))
    .filter((a): a is SessionArtifact => a !== null);

  return { links, files, generated };
}
