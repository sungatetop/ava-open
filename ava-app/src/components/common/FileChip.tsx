import React, { useState } from "react";
import { AnimatePresence } from "framer-motion";
import { X } from "lucide-react";
import type { Attachment } from "../../types/chat";
import { getAssetUrl } from "../../utils/asset";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { MediaViewer } from "./MediaViewer";
import { Tooltip } from "./Tooltip";

export interface FileChipProps {
  attachment: Attachment;
  /** 传入即渲染移除按钮（输入框待发送附件用）；消息内只读展示不传。 */
  onRemove?: () => void;
}

interface ChipBadge {
  /** 徽标短文本（PDF / DOC / XLS…，截断到 4 字符）。 */
  label: string;
  /** 徽标底色（语义色 CSS 变量）。 */
  bg: string;
}

/** 依据扩展名/MIME 解析徽标文本与语义色（对齐主流 IM 的文件类型配色直觉）。 */
function chipBadgeOf(a: Attachment): ChipBadge {
  const mime = a.mimeType || a.type || "";
  const ext = a.name.includes(".") ? (a.name.split(".").pop() || "").toUpperCase() : "";
  const label = ext ? ext.slice(0, 4) : "FILE";
  if (mime.startsWith("image/")) return { label, bg: "var(--color-accent)" };
  if (mime.startsWith("video/")) return { label, bg: "var(--color-accent)" };
  if (mime.startsWith("audio/")) return { label, bg: "var(--color-accent)" };
  if (mime === "application/pdf" || ext === "PDF") return { label: "PDF", bg: "var(--color-error)" };
  if (["DOC", "DOCX", "RTF", "ODT", "WPS"].includes(ext)) return { label: "DOC", bg: "var(--color-info)" };
  if (["XLS", "XLSX", "CSV", "ODS"].includes(ext)) return { label: ext === "CSV" ? "CSV" : "XLS", bg: "var(--color-success)" };
  if (["PPT", "PPTX", "ODP"].includes(ext)) return { label: "PPT", bg: "var(--color-warning)" };
  if (["ZIP", "RAR", "7Z", "TAR", "GZ", "BZ2"].includes(ext)) return { label: "ZIP", bg: "var(--color-text-secondary)" };
  if (["MD", "TXT", "LOG"].includes(ext)) return { label, bg: "var(--color-text-tertiary)" };
  if (["TS", "TSX", "JS", "JSX", "JSON", "PY", "RS", "GO", "JAVA", "HTML", "CSS", "SH", "SQL", "TOML", "YAML", "YML"].includes(ext))
    return { label, bg: "var(--color-info)" };
  return { label, bg: "var(--color-text-tertiary)" };
}

/** 附件类型（图片/视频/音频可预览，其余为普通文件）。 */
function chipKindOf(a: Attachment): "image" | "video" | "audio" | "file" {
  const mime = a.mimeType || a.type || "";
  if (mime.startsWith("image/") || /\.(png|jpe?g|gif|webp|svg|bmp)$/i.test(a.name)) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  return "file";
}

/**
 * 附件胶囊 chip（对齐参考稿：圆形类型徽标 + 文件名的紧凑胶囊）。
 * 同一形态复用于两处：输入框 omnibox 内的待发送附件行（onRemove 可移除）、
 * 用户消息气泡内与正文同行的内联附件展示（点击图片/音视频可全屏预览）。
 */
export const FileChip: React.FC<FileChipProps> = ({ attachment, onRemove }) => {
  const [open, setOpen] = useState(false);
  const kind = chipKindOf(attachment);
  // data/http/asset URL 直接可用；本地路径经 asset 协议转换，避免 file:// 被拦截。
  const src = getAssetUrl(attachment.url || attachment.path || "");
  const badge = chipBadgeOf(attachment);
  const previewable = kind !== "file" && src !== "";
  // 文件类且已落盘（有绝对路径）：点击在 Canvas 中按路径打开预览。
  // 输入框待发送附件（onRemove 存在）不触发，避免误触跳转。
  const openableInCanvas = kind === "file" && !onRemove && Boolean(attachment.path);

  const onClick = () => {
    if (previewable) {
      setOpen(true);
    } else if (openableInCanvas) {
      useSessionArtifactStore.getState().openFilePath(attachment.path!);
    }
  };

  return (
    <>
      <Tooltip
        content={openableInCanvas ? "在工作台（Canvas）中打开" : attachment.name}
        variant="multiline"
        side="top"
        wrapperClassName="inline-flex max-w-[240px] align-middle"
      >
        <span
          className="flex cursor-default items-center gap-1.5 rounded-full border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] py-1 pl-1 pr-2.5 shadow-sm theme-transition"
          onClick={onClick}
        >
          {kind === "image" && src ? (
            <img src={src} alt="" className="h-5 w-5 shrink-0 rounded-full object-cover" />
          ) : (
            <span
              className="flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full px-1 text-10 font-bold leading-none tracking-tight text-white"
              style={{ background: badge.bg }}
            >
              {badge.label}
            </span>
          )}
          <span className="truncate text-12 text-[var(--color-text-primary)]">{attachment.name}</span>
          {onRemove && (
            <Tooltip content="移除附件" side="top">
              <button
                type="button"
                aria-label="移除附件"
                className="-mr-1 shrink-0 rounded-full p-0.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
                onClick={(e) => {
                  e.stopPropagation();
                  onRemove();
                }}
              >
                <X size={11} />
              </button>
            </Tooltip>
          )}
        </span>
      </Tooltip>
      <AnimatePresence>
        {open && src && kind !== "file" && (
          <MediaViewer src={src} type={kind} fileName={attachment.name} onClose={() => setOpen(false)} />
        )}
      </AnimatePresence>
    </>
  );
};
