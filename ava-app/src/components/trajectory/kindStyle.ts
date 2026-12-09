// 轨迹账本的 kind 视觉映射与文本工具（行/时间线/详情面板共用）。
import { Archive, Brain, Info, Layers, RotateCw, Sparkles, User as UserIcon, Wrench } from "lucide-react";
import type { Message } from "../../types/chat";
import type { RowKind } from "./layout";

/** kind → 彩色图标样式（对齐 dsh 的 kindTag 配色语义，仅 icon + 颜色）。 */
export const KIND_STYLE: Record<RowKind, { label: string; icon: typeof UserIcon; cls: string }> = {
  user: { label: "用户", icon: UserIcon, cls: "text-[var(--tone-blue)]" },
  assistant: { label: "助手", icon: Sparkles, cls: "text-[var(--tone-violet)]" },
  thinking: { label: "思考", icon: Brain, cls: "text-[var(--color-text-secondary)]" },
  tool: { label: "工具", icon: Wrench, cls: "text-[var(--tone-amber)]" },
  retry: { label: "重试", icon: RotateCw, cls: "text-[var(--tone-orange)]" },
  context: { label: "上下文", icon: Info, cls: "text-[var(--tone-green)]" },
  compacted: { label: "已压缩", icon: Archive, cls: "text-[var(--color-text-secondary)]" },
  calls: { label: "调用", icon: Layers, cls: "text-[var(--tone-amber)]" },
};

/** 工具结果预览（对齐 dsh 「→ 结果」短摘要，截断 160）。 */
export function toolResultPreview(content?: string): string {
  if (!content) return "";
  const trimmed = content.trim();
  if (!trimmed) return "";
  let text: string;
  try {
    const parsed = JSON.parse(trimmed) as {
      result?: unknown;
      message?: unknown;
      output?: unknown;
      content?: unknown;
      detail?: unknown;
    };
    const candidate =
      (typeof parsed.result === "string" && parsed.result) ||
      (typeof parsed.output === "string" && parsed.output) ||
      (typeof parsed.message === "string" && parsed.message) ||
      (typeof parsed.content === "string" && parsed.content) ||
      (typeof parsed.detail === "string" && parsed.detail);
    if (typeof candidate === "string" && candidate.trim()) text = candidate.trim();
    else text = trimmed.slice(0, 160);
  } catch {
    text = trimmed.slice(0, 160);
  }
  return text.replace(/\s+/g, " ").slice(0, 160) + (text.length > 160 ? "…" : "");
}

/** 工具参数 JSON 文本。 */
export function toolArgsText(m: Message): string {
  const args = m.toolArgs;
  if (!args || Object.keys(args).length === 0) return "";
  try {
    return JSON.stringify(args);
  } catch {
    return "";
  }
}
