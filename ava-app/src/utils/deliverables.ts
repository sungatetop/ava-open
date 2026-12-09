// 交付物坐标工具（Present 显式交付）。
// 本轮交付卡片只显示 Present 工具交付的结果（对齐 dsh：文件编辑不进 tail 卡片，
// 保持为过程区的普通工具行）。行集 = live deliverables 事件（权威归一化坐标）
// ∪ transcript 重放推导（历史轮兜底，方案 A），同路径 live 优先。

import type { Message } from "../types/chat";
import type { PresentedFileRef, TurnDeliverables } from "../types/deliverables";
import { extractJsonObject, fileName, normalizeKey } from "./artifactExtractor";

/** 会话级显式交付汇总（多轮产物）：live 轮登记 ∪ transcript Present 结果重放推导，
 *  同路径 live 为准。供工作面板产物区与各轮交付卡片共用同一口径。 */
export function extractSessionPresented(
  messages: Message[],
  liveTurnDeliverables?: Record<string, TurnDeliverables>,
): PresentedFileRef[] {
  const live = Object.values(liveTurnDeliverables ?? {}).flatMap((t) => t.presented ?? []);
  return mergePresentedFiles(live, extractPresentedFromMessages(messages));
}

/** live 事件坐标与 transcript 重放推导合并：同路径以 live 事件为准（权威归一化坐标）。 */
export function mergePresentedFiles(
  live: PresentedFileRef[],
  derived: PresentedFileRef[],
): PresentedFileRef[] {
  const map = new Map<string, PresentedFileRef>();
  for (const file of derived) map.set(normalizeKey(file.path), file);
  for (const file of live) map.set(normalizeKey(file.path), file);
  return [...map.values()];
}

/**
 * 从单轮 tool 消息重放推导显式交付（方案 A 历史兜底）：解析成功 Present 工具
 * 结果里的 files 坐标（落盘 transcript，含归一化 path/display/description）。
 * 同路径重复宣告以最新为准（对齐 applier 的 live 语义）。
 */
export function extractPresentedFromMessages(messages: Message[]): PresentedFileRef[] {
  const map = new Map<string, PresentedFileRef>();
  for (const msg of messages) {
    if (msg.role !== "tool" || msg.toolName !== "Present" || msg.toolStatus === "error") continue;
    for (const file of parsePresentedResult(msg.content)) {
      map.set(normalizeKey(file.path), file);
    }
  }
  return [...map.values()];
}

/** 解析 Present 工具结果正文（`{"files":[{path,display,description?}]}`，允许带前后缀文本）。 */
function parsePresentedResult(content: string): PresentedFileRef[] {
  const json = extractJsonObject(content ?? "");
  if (!json) return [];
  try {
    const files = (JSON.parse(json) as { files?: unknown }).files;
    if (!Array.isArray(files)) return [];
    const rows: PresentedFileRef[] = [];
    for (const entry of files) {
      const e = entry as { path?: unknown; display?: unknown; description?: unknown };
      const path = typeof e.path === "string" ? e.path.trim() : "";
      if (!path) continue;
      rows.push({
        path,
        display: typeof e.display === "string" && e.display ? e.display : fileName(path),
        description: typeof e.description === "string" ? e.description : undefined,
      });
    }
    return rows;
  } catch {
    return [];
  }
}
