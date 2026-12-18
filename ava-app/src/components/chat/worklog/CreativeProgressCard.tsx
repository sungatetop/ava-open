import { useMemo } from "react";
import { Loader2, ImageIcon, Video, AlertCircle, CheckCircle2 } from "lucide-react";
import type { Message } from "../../../types/chat";
import { detectMedia } from "../../../utils/mediaDetect";
import { InlineMediaPreview } from "./InlineMediaPreview";

interface CreativeProgressCardProps {
  message: Message;
}

/** 从工具结果中提取创作任务状态（running / completed / failed）。 */
function parseCreativeState(message: Message): {
  status: "running" | "completed" | "failed";
  error?: string;
  isVideo?: boolean;
} {
  const toolStatus = message.toolStatus;
  if (toolStatus === "error") {
    return { status: "failed", error: message.toolReason || message.content || "任务执行失败" };
  }

  // 工具已成功结束（实时 tool_end 或历史消息重载），无论 content 是否含 status 均视为完成。
  if (toolStatus === "success") {
    return { status: "completed", isVideo: isVideoLike(parseJson(message.content)) };
  }

  // 兼容 ExecuteDeferredTool 包装：外层 status + 内层 result。
  const data = parseJson(message.content);
  const inner = data && data.result && typeof data.result === "object" ? (data.result as Record<string, unknown>) : null;
  const effective = inner || data || {};
  const rawStatus = String(effective.status || effective.state || data?.status || "");
  const hasError = effective && (effective.error || effective.failed);
  if (hasError) {
    return {
      status: "failed",
      error: String(effective.message || effective.error || "创作失败"),
    };
  }
  if (rawStatus === "completed" || rawStatus === "success" || rawStatus === "done") {
    return { status: "completed", isVideo: isVideoLike(effective) };
  }
  if (rawStatus === "failed") {
    return { status: "failed", error: String(effective.message || "创作失败") };
  }
  return { status: "running", isVideo: isVideoLike(effective) };
}

function parseJson(text: string): Record<string, unknown> | null {
  if (!text) return null;
  const start = text.indexOf("{");
  if (start < 0) return null;
  try {
    const parsed = JSON.parse(text.slice(start));
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function isVideoLike(data: Record<string, unknown> | null): boolean {
  if (!data) return false;
  // ExecuteDeferredTool 包装：真实工具名在 tool_name，类型在 result。
  const toolName = String(data.tool_name || "");
  if (toolName.includes("video")) return true;
  const inner =
    data.result && typeof data.result === "object" ? (data.result as Record<string, unknown>) : data;
  const taskType = String(inner.task_type || inner.type || "");
  if (taskType.includes("video") || toolName.includes("video")) return true;
  const p = String(inner.prompt || "");
  return p.toLowerCase().includes("video");
}

/** 提取用于媒体检测的有效结果文本（兼容 ExecuteDeferredTool 包装的 result 字段）。 */
function effectiveResultContent(content: string): string {
  const data = parseJson(content);
  if (data && data.result && typeof data.result === "object") {
    return JSON.stringify(data.result);
  }
  return content;
}

/** 创作工具结果卡片：运行中（动画进度条）/ 完成（内联媒体预览）/ 失败（错误信息）。 */
export function CreativeProgressCard({ message }: CreativeProgressCardProps) {
  const state = useMemo(() => parseCreativeState(message), [message]);

  const media = useMemo(() => {
    if (state.status !== "completed") return null;
    return detectMedia(effectiveResultContent(message.content));
  }, [message.content, state.status]);

  // 完成态：内联展示结果媒体
  if (state.status === "completed") {
    if (media) {
      return <InlineMediaPreview media={media} />;
    }
    return (
      <div className="flex items-center gap-2 rounded-sm bg-[var(--color-success-subtle)] px-3 py-2 text-[length:var(--wl-sub-size)] text-[var(--color-success)]">
        <CheckCircle2 size={15} />
        <span>创作已完成</span>
      </div>
    );
  }

  // 失败态
  if (state.status === "failed") {
    return (
      <div className="flex flex-col gap-2 rounded-sm border border-[var(--color-error-muted)] bg-[var(--color-error-subtle)] px-3 py-2">
        <div className="flex items-center gap-2 text-[length:var(--wl-sub-size)] font-semibold text-[var(--color-error)]">
          <AlertCircle size={15} />
          <span>创作失败</span>
        </div>
        {state.error && (
          <p className="text-[length:var(--wl-sub-size)] leading-relaxed text-[var(--color-error)]">{state.error}</p>
        )}
      </div>
    );
  }

  // 运行中：动画进度条
  return (
    <div className="flex flex-col gap-2.5 rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2.5">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2.5">
          <div className="grid h-7 w-7 place-items-center rounded-sm bg-[var(--color-accent-subtle)] text-[var(--color-accent)] animate-pulse">
            {state.isVideo ? <Video size={15} /> : <ImageIcon size={15} />}
          </div>
          <div className="flex flex-col">
            <span className="text-[length:var(--wl-sub-size)] font-semibold text-[var(--color-text-primary)]">创作引擎处理中</span>
            <span className="text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
              {state.isVideo ? "视频生成耗时较长" : "图片生成中"}
            </span>
          </div>
        </div>
        <Loader2 size={14} className="animate-spin text-[var(--color-text-tertiary)]" />
      </div>

      <div className="space-y-1.5">
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-bg-hover)] shadow-inner">
          <div
            className="h-full w-[60%] rounded-full bg-[var(--color-accent)] transition-[width] duration-[var(--duration-slow)] ease-out"
          />
        </div>
        <p className="text-[length:var(--wl-meta-size)] italic text-[var(--color-text-tertiary)]">
          {state.isVideo ? "视频生成可能需要 1-5 分钟，请耐心等待" : "生成过程可能需要 1-3 分钟，请耐心等待"}
        </p>
      </div>
    </div>
  );
}
