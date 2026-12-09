// 群文件预览共享辅助：预览类型判定 / MIME 推断 / 大小格式化 / 文件图标。
// 供消息内文件卡（FileMessageCard）与 Canvas 群资源查看器（GroupResourcesViewer）共用。
import { FileText, File as FileIcon, FileArchive, FileSpreadsheet, FileImage } from "lucide-react";

export type PreviewKind = "image" | "video" | "audio" | "text";

// 三组可预览扩展名须与 Canvas 的 extToType 保持一致：群文件卡能预览的类型，
// 打开到 Canvas 也必须能渲染，任一清单遗漏都会表现为「有的文件点开是空/下载」。
const IMAGE_EXTS = ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico"];
const VIDEO_EXTS = ["mp4", "webm", "mov", "avi", "mkv", "ogv"];
const AUDIO_EXTS = ["mp3", "wav", "ogg", "oga", "flac", "m4a", "aac"];
const TEXT_EXTS = [
  "txt", "md", "markdown", "json", "jsonc", "csv", "tsv", "log", "xml", "yml", "yaml",
  "toml", "ini", "env", "properties", "html", "htm", "css", "scss", "less", "vue", "svelte",
  "js", "mjs", "cjs", "mts", "cts", "jsx", "ts", "tsx", "py", "rs", "go", "java", "kt", "kts",
  "c", "h", "cpp", "hpp", "cs", "rb", "php", "dart", "lua", "sql", "swift",
  "sh", "bash", "zsh", "ps1", "bat", "cmd",
];

/** 依据扩展名判定预览类型；不可预览返回 null（仅提供下载）。 */
export function previewKind(name: string): PreviewKind | null {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (IMAGE_EXTS.includes(ext)) return "image";
  if (VIDEO_EXTS.includes(ext)) return "video";
  if (AUDIO_EXTS.includes(ext)) return "audio";
  if (TEXT_EXTS.includes(ext)) return "text";
  return null;
}

/** 依据扩展名推断 MIME（blob URL 需正确类型才能内联渲染/播放）。 */
export function mimeOf(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp", ico: "image/x-icon",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg", mov: "video/quicktime",
    avi: "video/x-msvideo", mkv: "video/x-matroska",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", ogg: "audio/ogg",
    flac: "audio/flac", aac: "audio/aac", m4a: "audio/mp4",
    txt: "text/plain", md: "text/markdown", json: "application/json", csv: "text/csv",
    pdf: "application/pdf",
  };
  return map[ext] || (TEXT_EXTS.includes(ext) ? "text/plain" : "application/octet-stream");
}

/** 字节数人性化显示（形如 "52 B" / "1.2 MB"）。 */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

/** 按扩展名选择文件图标。 */
export function fileIcon(name: string, size = 18) {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (IMAGE_EXTS.includes(ext))
    return <FileImage size={size} className="shrink-0 text-[var(--color-info)]" />;
  if (["zip", "rar", "7z", "tar", "gz"].includes(ext))
    return <FileArchive size={size} className="shrink-0 text-[var(--color-warning)]" />;
  if (["xls", "xlsx", "csv"].includes(ext))
    return <FileSpreadsheet size={size} className="shrink-0 text-[var(--color-success)]" />;
  if (["txt", "md", "pdf", "doc", "docx"].includes(ext))
    return <FileText size={size} className="shrink-0 text-[var(--color-accent)]" />;
  return <FileIcon size={size} className="shrink-0 text-[var(--color-text-tertiary)]" />;
}
