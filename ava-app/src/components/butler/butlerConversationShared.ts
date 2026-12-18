/**
 * 管家对话共享工具：时间格式化、条目摘要、附件 MIME 推断与本地文件打开。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动），供对话流 / 消息行 /
 * 输入区与 ButlerWindow 复用。
 */

import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import type { ButlerConversationEntry } from "../../types/butler";

/** 信箱级别 → 视觉语义（§5.5 注意力分级）。 */
export const LEVEL_CLASS: Record<string, string> = {
  L2: "var(--color-text-secondary)",
  L3: "var(--color-warning)",
  L4: "var(--color-danger)",
};

/** 从任意路径取文件名（兼容 / 与 \ 分隔及尾部分隔符）。 */
export const fileNameOf = (p: string) => p.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || p;

/** 条目时间解析（兼容毫秒字符串与 ISO 风格；无效返回 null）。 */
export function tsDate(ts: string): Date | null {
  if (!ts) return null;
  const ms = Number(ts);
  const d = Number.isFinite(ms) && ms > 0 ? new Date(ms) : new Date(ts);
  return Number.isNaN(d.getTime()) ? null : d;
}

const pad2 = (n: number) => String(n).padStart(2, "0");

/** 日期分组标题（微信式居中灰字：2026-11-07）。 */
export const formatDay = (d: Date) => `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;

/** 行内时间（HH:MM）。 */
export const formatTime = (d: Date) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;

/** 活动条用时（mm:ss；不足 1 分钟也按 00:xx 展示）。 */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  return `${pad2(Math.floor(total / 60))}:${pad2(total % 60)}`;
}

/** 工具名 → 活动条短语（未知工具回退「处理中」；只表达阶段，不暴露参数）。 */
const TOOL_ACTIVITY_LABEL: Record<string, string> = {
  create_session: "正在派发新会话",
  send_message_to_session: "正在跟进已有会话",
  list_sessions: "正在盘点会话",
  list_workspaces: "正在盘点工作区",
  send_message_to_user: "正在整理回复",
};

export const toolActivityLabel = (name: string) => TOOL_ACTIVITY_LABEL[name] ?? "处理中";

/** 条目摘要（聊天记录列表行用；非文本按形态标注，文件展开文件名）。 */
export function entrySummary(e: ButlerConversationEntry): string {
  const kind = e.kind ?? "text";
  if (kind === "image") return "[图片]";
  if (kind === "video") return "[视频]";
  if (kind === "file") return `[文件] ${fileNameOf(e.content)}`;
  return e.content;
}

/** 待上传附件：web/图片携带内容 Blob，Tauri 文档类仅携带本地路径（服务端复制）。 */
export type PickedFile = { name: string; mime: string } & ({ blob: Blob } | { srcPath: string });

/** 依据文件扩展名推断 MIME（Tauri 路径直传时没有浏览器提供的 MIME）。 */
export function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp", ico: "image/x-icon",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg", mov: "video/quicktime",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", flac: "audio/flac", aac: "audio/aac",
    pdf: "application/pdf", txt: "text/plain", md: "text/markdown",
    json: "application/json", csv: "text/csv",
  };
  return map[ext] || "application/octet-stream";
}

/** 是否为图片扩展名（Tauri 选文件时需要读回内容做多模态内联）。 */
export const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|svg|bmp|ico)$/i;

/** 用系统默认程序打开本地文件（plugin-opener；浏览器验证模式静默降级）。 */
export async function openLocalFile(path: string) {
  try {
    const { openPath } = await import("@tauri-apps/plugin-opener");
    await openPath(path);
  } catch (err) {
    console.debug("[butler] 打开文件不可用:", err);
  }
}

/** 在文件管理器中定位本地文件（plugin-opener；浏览器验证模式静默降级）。 */
export async function revealLocalFile(path: string) {
  try {
    const { revealItemInDir } = await import("@tauri-apps/plugin-opener");
    await revealItemInDir(path);
  } catch (err) {
    console.debug("[butler] 定位文件不可用:", err);
  }
}

/** 在 Canvas 工作台打开文件（交付物图片等统一入口，复用工作台预览器）。 */
export function openInCanvas(path: string) {
  useSessionArtifactStore.getState().openFilePath(path);
}
