import { useMemo } from "react";
import { Workflow } from "lucide-react";
import type { Message } from "../../../types/chat";
import type { MediaPreviewData } from "../../../utils/mediaDetect";
import { InlineMediaPreview } from "./InlineMediaPreview";

/** comfy_run_workflow 结果 JSON 的产物条目（与后端 RunResult.outputs 同构）。 */
interface ComfyRunOutput {
  kind?: unknown;
  path?: unknown;
  bytes?: unknown;
}

interface ComfyRunResult {
  prompt_id?: unknown;
  elapsed_secs?: unknown;
  outputs?: unknown;
}

/** 解析 comfy 执行结果：含 outputs 数组或 prompt_id 字段即认定；否则 null
 *  （运行中短语 / cancelled 等非结果 JSON 落回原始正文渲染）。 */
function parseComfyRun(text: string): ComfyRunResult | null {
  if (!text) return null;
  try {
    const parsed: unknown = JSON.parse(text);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      const o = parsed as ComfyRunResult;
      return Array.isArray(o.outputs) || typeof o.prompt_id === "string" ? o : null;
    }
  } catch {
    // 非 JSON 正文 → null
  }
  return null;
}

/** 依据扩展名兜底推断产物类别（kind 字段缺失时）。 */
function kindFromPath(path: string): "image" | "video" | "audio" | null {
  const ext = path.split(/[\\/]/).pop()?.split(".").pop()?.toLowerCase() || "";
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp"].includes(ext)) return "image";
  if (["mp4", "webm", "mov", "avi", "mkv"].includes(ext)) return "video";
  if (["mp3", "wav", "ogg", "flac", "m4a", "aac"].includes(ext)) return "audio";
  return null;
}

/** 人类可读文件大小。 */
function humanizeBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** 秒 → humanized 时长（对齐 StepRow 的耗时徽标口径）。 */
function humanizeSecs(secs: number): string {
  if (secs < 60) return `${Math.round(secs)}s`;
  const minutes = Math.floor(secs / 60);
  return `${minutes}m ${Math.round(secs - minutes * 60)}s`;
}

/** comfy 产物 → 内联媒体预览数据（本地路径由 InlineMediaPreview 经
 *  /v1/files/base64 解析为 data URL）；无法判定类别的产物不计入预览。 */
function toMedia(output: ComfyRunOutput): MediaPreviewData | null {
  const path = typeof output.path === "string" ? output.path.trim() : "";
  if (!path) return null;
  const kind =
    output.kind === "image" || output.kind === "video" || output.kind === "audio"
      ? output.kind
      : kindFromPath(path);
  if (!kind) return null;
  return { kind, url: path, local: true, title: path.split(/[\\/]/).pop() || path };
}

/** ComfyUI 工作流执行结果卡：运行中 → 执行提示；完成 → 产物逐项内联预览
 *  （对齐创作工具结果的渲染）+ 元信息行（产物数 / 耗时 / 体积）。 */
export function ComfyRunResultCard({ message, content }: { message: Message; content: string }) {
  const data = useMemo(() => parseComfyRun(content), [content]);

  const outputs = useMemo(() => {
    const raw = Array.isArray(data?.outputs) ? (data?.outputs as ComfyRunOutput[]) : [];
    return raw.map(toMedia).filter((m): m is MediaPreviewData => m !== null);
  }, [data]);

  // 运行中：行首示意 icon 呼吸动画兼状态指示（不再叠加独立 spinner）。
  if (message.toolStatus === "running") {
    return (
      <div className="flex items-center gap-2.5 rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2.5">
        <div className="grid h-7 w-7 place-items-center rounded-sm bg-[var(--color-accent-subtle)] text-[var(--color-accent)] animate-pulse">
          <Workflow size={15} />
        </div>
        <span className="text-[length:var(--wl-sub-size)] text-[var(--color-text-secondary)]">
          ComfyUI 工作流执行中{message.toolArgs?.workflow ? `：${String(message.toolArgs.workflow)}` : ""}
        </span>
      </div>
    );
  }

  // 结果 JSON 无法识别：交回 ToolDetail 落回原始正文。
  if (!data) return null;

  const elapsed = typeof data.elapsed_secs === "number" ? data.elapsed_secs : null;
  const totalBytes = (Array.isArray(data.outputs) ? (data.outputs as ComfyRunOutput[]) : [])
    .reduce((sum, o) => sum + (typeof o.bytes === "number" ? o.bytes : 0), 0);

  if (outputs.length === 0) {
    return (
      <div className="flex items-center gap-1.5 rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-secondary)]">
        <Workflow size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
        <span>工作流执行完成，无产物输出</span>
        {elapsed !== null && (
          <span className="ml-auto text-[length:var(--wl-meta-size)] tabular-nums text-[var(--color-text-tertiary)]">
            {humanizeSecs(elapsed)}
          </span>
        )}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-2">
      {outputs.map((media, i) => (
        <InlineMediaPreview key={i} media={media} />
      ))}
      <div className="flex items-center gap-1.5 px-0.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
        <span>{outputs.length} 个产物</span>
        {elapsed !== null && <span>· 耗时 {humanizeSecs(elapsed)}</span>}
        {totalBytes > 0 && <span>· 共 {humanizeBytes(totalBytes)}</span>}
      </div>
    </div>
  );
}

/** comfy_list_workflows 结果条目（enabled_workflow_summaries 摘要投影）；
 *  params 仅旧会话结果携带（现为 param_count），保留兼容渲染。 */
interface ComfyListWorkflow {
  name?: unknown;
  modality?: unknown;
  media_slots?: unknown;
  param_count?: unknown;
  params?: unknown;
}

/** 模态 → 中文标签。 */
function modalityLabel(m: unknown): string {
  if (m === "image") return "图片";
  if (m === "video") return "视频";
  if (m === "audio") return "音频";
  return "";
}

/** 工作流目录卡：名称 + 模态/槽位/参数摘要的结构化列表（替代裸 JSON）。 */
export function ComfyListResultCard({ content }: { content: string }) {
  const workflows = useMemo(() => {
    if (!content) return [];
    try {
      const parsed: unknown = JSON.parse(content);
      const o = parsed && typeof parsed === "object" ? (parsed as { workflows?: unknown }) : null;
      return Array.isArray(o?.workflows) ? (o.workflows as ComfyListWorkflow[]) : [];
    } catch {
      return [];
    }
  }, [content]);

  if (workflows.length === 0) return null;

  return (
    <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60">
      <div className="flex items-center gap-1.5 border-b border-[var(--color-border-default)] px-3 py-1.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
        <Workflow size={12} className="shrink-0" />
        <span>工作流目录 · {workflows.length} 个</span>
      </div>
      <div className="max-h-64 divide-y divide-[var(--color-border-default)] overflow-y-auto">
        {workflows.map((w, i) => {
          const name = typeof w.name === "string" ? w.name : "";
          const slots = Array.isArray(w.media_slots) ? w.media_slots.length : 0;
          // 新摘要投影只有 param_count；旧会话结果无该字段，回退 params 数组长度。
          const params =
            typeof w.param_count === "number"
              ? w.param_count
              : Array.isArray(w.params)
                ? w.params.length
                : 0;
          return (
            <div key={i} className="flex items-center gap-2 px-3 py-1.5 text-[length:var(--wl-sub-size)]">
              <span className="min-w-0 truncate font-mono text-[var(--color-text-secondary)]">{name}</span>
              <span className="ml-auto shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
                {modalityLabel(w.modality)}
                {slots > 0 ? ` · ${slots} 图片槽位` : ""}
                {params > 0 ? ` · ${params} 参数` : ""}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** comfy_get_workflow 结果条目（workflow_tool_detail 详情投影）。 */
interface ComfyGetResult {
  name?: unknown;
  modality?: unknown;
  media_slots?: unknown;
  param_count?: unknown;
  params?: unknown;
}

/** 参数目录条目（name/kind/default/options/min/max，无内部寻址字段）。 */
interface ComfyParam {
  name?: unknown;
  kind?: unknown;
  default?: unknown;
  options?: unknown;
  min?: unknown;
  max?: unknown;
}

/** 参数类型 → 中文标签。 */
function paramKindLabel(kind: unknown): string {
  switch (kind) {
    case "text":
      return "文本";
    case "seed":
      return "种子";
    case "int":
      return "整数";
    case "float":
      return "数值";
    case "bool":
      return "布尔";
    case "enum":
      return "枚举";
    default:
      return typeof kind === "string" ? kind : "";
  }
}

/** 参数取值约束摘要：默认值 + 值域（枚举项数 / 数值范围）。 */
function paramRangeText(p: ComfyParam): string {
  const parts: string[] = [];
  if (p.default !== null && p.default !== undefined && p.default !== "") {
    parts.push(`默认 ${String(p.default)}`);
  }
  if (Array.isArray(p.options) && p.options.length > 0) {
    const first = p.options.slice(0, 3).map((o) => String(o)).join(" / ");
    const more = p.options.length > 3 ? ` 等 ${p.options.length} 项` : "";
    parts.push(`可选 ${first}${more}`);
  }
  const min = typeof p.min === "number" ? p.min : null;
  const max = typeof p.max === "number" ? p.max : null;
  if (min !== null && max !== null) parts.push(`${min}–${max}`);
  else if (min !== null) parts.push(`≥ ${min}`);
  else if (max !== null) parts.push(`≤ ${max}`);
  return parts.join(" · ");
}

/** ComfyUI 工作流参数详情卡（comfy_get_workflow）：单工作流完整参数目录。 */
export function ComfyGetResultCard({ content }: { content: string }) {
  const detail = useMemo<ComfyGetResult | null>(() => {
    if (!content) return null;
    try {
      const parsed: unknown = JSON.parse(content);
      return parsed && typeof parsed === "object" && !Array.isArray(parsed)
        ? (parsed as ComfyGetResult)
        : null;
    } catch {
      return null;
    }
  }, [content]);

  const params = useMemo(
    () => (Array.isArray(detail?.params) ? (detail?.params as ComfyParam[]) : []),
    [detail],
  );

  // 非 JSON 正文 / 无任何可展示字段：交回 ToolDetail 落回原始正文。
  if (!detail || (params.length === 0 && detail.param_count === undefined && !detail.name)) {
    return null;
  }

  const name = typeof detail.name === "string" ? detail.name : "";
  const slots = Array.isArray(detail.media_slots) ? detail.media_slots.length : 0;

  return (
    <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60">
      <div className="flex items-center gap-1.5 border-b border-[var(--color-border-default)] px-3 py-1.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
        <Workflow size={12} className="shrink-0" />
        <span className="min-w-0 truncate">工作流参数 · {name}</span>
        <span className="ml-auto shrink-0">
          {modalityLabel(detail.modality)}
          {slots > 0 ? ` · ${slots} 图片槽位` : ""}
        </span>
      </div>
      <div className="max-h-64 divide-y divide-[var(--color-border-default)] overflow-y-auto">
        {params.map((p, i) => (
          <div key={i} className="flex items-center gap-2 px-3 py-1.5 text-[length:var(--wl-sub-size)]">
            <span className="min-w-0 truncate font-mono text-[var(--color-text-secondary)]">
              {typeof p.name === "string" ? p.name : ""}
            </span>
            <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
              {paramKindLabel(p.kind)}
            </span>
            <span className="ml-auto min-w-0 truncate text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
              {paramRangeText(p)}
            </span>
          </div>
        ))}
        {params.length === 0 && (
          <div className="px-3 py-1.5 text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
            无具名参数
          </div>
        )}
      </div>
    </div>
  );
}
