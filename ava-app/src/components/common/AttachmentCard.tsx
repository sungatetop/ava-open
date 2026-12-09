import React, { useState } from "react";
import { AnimatePresence } from "framer-motion";
import { FileText, Image as ImageIcon, Play, Volume2, ExternalLink } from "lucide-react";
import type { Attachment } from "../../types/chat";
import { getAssetUrl } from "../../utils/asset";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { MediaViewer } from "./MediaViewer";
import { Tooltip } from "./Tooltip";

/** 依据 type/mimeType 判定媒体类别。 */
function mediaTypeOf(a: Attachment): "image" | "video" | "audio" | "file" {
  const mime = a.mimeType || a.type || "";
  if (mime.startsWith("image/") || /\.(png|jpe?g|gif|webp|svg|bmp)$/i.test(a.name)) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  return "file";
}

/** 人性化的体积文本（KB/MB）。 */
function sizeTextOf(a: Attachment): string {
  if (!a.size) return "";
  return a.size >= 1024 * 1024
    ? `${(a.size / 1024 / 1024).toFixed(1)} MB`
    : `${Math.max(1, Math.round(a.size / 1024))} KB`;
}

/** 附件卡片：图片/视频/音频/普通文件四类，点击媒体可全屏预览。 */
export const AttachmentCard: React.FC<{ attachment: Attachment }> = ({ attachment }) => {
  const [open, setOpen] = useState(false);
  const kind = mediaTypeOf(attachment);
  // data/http/asset URL 直接可用；本地路径经 asset 协议转换，避免 file:// 被拦截。
  const src = getAssetUrl(attachment.url || attachment.path || "");
  const sizeText = sizeTextOf(attachment);

  // 图片：直接展示缩略图，点击全屏
  if (kind === "image") {
    return (
      <>
        <div className="group mt-2 max-w-sm overflow-hidden rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-sm theme-transition">
          {src && (
            <img
              src={src}
              alt={attachment.name}
              className="h-auto max-h-64 w-full cursor-zoom-in object-cover"
              onClick={() => setOpen(true)}
            />
          )}
          <div className="flex items-center justify-between border-t border-[var(--color-border-subtle)] p-2">
            <div className="flex min-w-0 items-center gap-2">
              <ImageIcon size={14} className="shrink-0 text-[var(--color-accent)]" />
              <span className="truncate text-11 font-medium text-[var(--color-text-secondary)]">{attachment.name}</span>
              {sizeText && <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">{sizeText}</span>}
            </div>
            <Tooltip content="全屏查看" side="top">
              <button
                onClick={() => setOpen(true)}
                aria-label="全屏查看"
                className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
              >
                <ExternalLink size={14} />
              </button>
            </Tooltip>
          </div>
        </div>

        <AnimatePresence>
          {open && src && (
            <MediaViewer src={src} type="image" fileName={attachment.name} onClose={() => setOpen(false)} />
          )}
        </AnimatePresence>
      </>
    );
  }

  // 视频
  if (kind === "video") {
    return (
      <>
        <div
          className="group mt-2 max-w-sm cursor-pointer overflow-hidden rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-sm theme-transition"
          onClick={() => setOpen(true)}
        >
          {src && (
            <div className="relative">
              <video src={src} className="h-auto max-h-48 w-full object-cover" preload="metadata" />
              <div className="absolute inset-0 flex items-center justify-center bg-[var(--color-bg-scrim)] transition-colors group-hover:bg-[var(--color-bg-scrim-strong)]">
                <div className="flex h-12 w-12 items-center justify-center rounded-full bg-[var(--color-bg-panel)] shadow-lg">
                  <Play size={20} className="ml-0.5 text-[var(--color-accent)]" />
                </div>
              </div>
            </div>
          )}
          <div className="flex items-center gap-2 border-t border-[var(--color-border-subtle)] p-2">
            <Play size={14} className="shrink-0 text-[var(--color-accent)]" />
            <span className="truncate text-11 font-medium text-[var(--color-text-secondary)]">{attachment.name}</span>
          </div>
        </div>

        <AnimatePresence>
          {open && src && (
            <MediaViewer src={src} type="video" fileName={attachment.name} onClose={() => setOpen(false)} />
          )}
        </AnimatePresence>
      </>
    );
  }

  // 音频
  if (kind === "audio") {
    return (
      <>
        <div
          className="mt-2 flex max-w-sm cursor-pointer items-center gap-3 rounded-md border border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] p-3 transition-colors hover:bg-[var(--color-accent-muted)]"
          onClick={() => setOpen(true)}
        >
          <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-gradient)]">
            <Volume2 size={20} className="text-[var(--color-text-on-accent)]" />
          </div>
          <div className="min-w-0 flex-1">
            <p className="truncate text-xs font-semibold text-[var(--color-accent)]">{attachment.name}</p>
            <p className="mt-0.5 text-11 text-[var(--color-accent)]">点击播放</p>
          </div>
          <Play size={18} className="shrink-0 text-[var(--color-accent)]" />
        </div>

        <AnimatePresence>
          {open && src && (
            <MediaViewer src={src} type="audio" fileName={attachment.name} onClose={() => setOpen(false)} />
          )}
        </AnimatePresence>
      </>
    );
  }

  // 普通文件：卡片可点击，按落盘绝对路径在 Canvas 中打开预览（附件由服务端
  // 上传进系统缓存并回传绝对路径；无 path 的旧数据/排队项不可点）。
  const openInCanvas = () => {
    if (attachment.path) useSessionArtifactStore.getState().openFilePath(attachment.path);
  };
  return (
    <Tooltip
      content="在工作台（Canvas）中打开"
      variant="multiline"
      side="top"
      disabled={!attachment.path}
      wrapperClassName="mt-2 block max-w-sm"
    >
      <div
        className={`flex items-center gap-3 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3 shadow-sm transition-colors theme-transition ${
          attachment.path ? "cursor-pointer hover:bg-[var(--color-bg-hover)]" : ""
        }`}
        onClick={openInCanvas}
      >
        <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md bg-[var(--color-bg-input)] text-[var(--color-text-tertiary)]">
          <FileText size={20} />
        </div>
        <div className="min-w-0 flex-1">
          <p className="truncate text-xs font-semibold text-[var(--color-text-primary)]">{attachment.name}</p>
          <p className="mt-0.5 text-11 tracking-wide text-[var(--color-text-tertiary)]">
            {attachment.type.split("/").pop() || "FILE"}
            {sizeText ? ` · ${sizeText}` : ""}
          </p>
        </div>
      </div>
    </Tooltip>
  );
};

