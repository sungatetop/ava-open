import { useEffect, useState } from "react";
import { AnimatePresence } from "framer-motion";
import { Maximize2, Clapperboard, Volume2, Play, Loader } from "lucide-react";
import type { MediaPreviewData } from "../../../utils/mediaDetect";
import { filesApi } from "../../../api/files";
import { ttsApi } from "../../../api/tts";
import { MediaViewer } from "../../common/MediaViewer";
import { Tooltip } from "../../common/Tooltip";

interface InlineMediaPreviewProps {
  media: MediaPreviewData;
}

/** 依据扩展名推断 MIME 类型（用于本地文件 base64 预览）。 */
function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime", avi: "video/x-msvideo",
    mp3: "audio/mpeg", wav: "audio/wav", ogg: "audio/ogg", flac: "audio/flac", m4a: "audio/mp4", aac: "audio/aac",
  };
  return map[ext] || "application/octet-stream";
}

/** 解析展示源：data/http 直用；TTS 缓存产物经 /v1/tts/audio 取 objectURL；
 * 其余本地路径经 /v1/files/base64 读取为 data URL。 */
function useResolvedSrc(media: MediaPreviewData): { src: string; state: "loading" | "ready" | "error" } {
  const { url, local, tts } = media;
  // 本地路径首帧不能直接当 src 渲染（web 模式会被解析成 file:// 而报错），
  // 初始即为 loading，待解析完成后再渲染。
  const [src, setSrc] = useState(() => (local ? "" : url));
  const [state, setState] = useState<"loading" | "ready" | "error">(() => (local ? "loading" : "ready"));

  useEffect(() => {
    if (!local) {
      setSrc(url);
      setState("ready");
      return;
    }
    let cancelled = false;
    // objectURL 需在清理时回收（tts 分支）；data URL 无需回收。
    let revoke: string | null = null;
    setState("loading");
    const load = tts
      ? ttsApi.audioObjectUrl(url).then((objectUrl) => {
          revoke = objectUrl;
          return objectUrl;
        })
      : filesApi.readBase64(url).then((res) => `data:${mimeFromName(url)};base64,${res.base64}`);
    load
      .then((resolved) => {
        if (cancelled) {
          if (revoke) URL.revokeObjectURL(revoke);
          return;
        }
        setSrc(resolved);
        setState("ready");
      })
      .catch(() => {
        if (cancelled) return;
        setState("error");
      });
    return () => {
      cancelled = true;
      if (revoke) URL.revokeObjectURL(revoke);
    };
  }, [url, local, tts]);

  return { src, state };
}

/** 聊天流内联媒体预览：图片/视频/音频，点击可全屏查看。 */
export function InlineMediaPreview({ media }: InlineMediaPreviewProps) {
  const [open, setOpen] = useState(false);
  const { src, state } = useResolvedSrc(media);

  const label = media.kind === "image" ? "图片结果" : media.kind === "video" ? "视频结果" : "音频结果";
  const Icon = media.kind === "image" ? Clapperboard : media.kind === "video" ? Clapperboard : Volume2;

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center gap-1.5 text-[length:var(--wl-meta-size)] font-semibold tracking-wide text-[var(--color-text-tertiary)]">
        <Icon size={10} />
        <span>{label}</span>
        {media.title && <span className="normal-case tracking-normal">· {media.title}</span>}
      </div>

      <div className="overflow-hidden rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
        {state === "loading" && (
          <div className="flex h-32 items-center justify-center gap-2 text-[var(--color-text-tertiary)]">
            <Loader size={16} className="animate-spin" />
            <span className="text-[length:var(--wl-sub-size)]">正在加载…</span>
          </div>
        )}

        {state === "error" && (
          <div className="flex h-24 items-center justify-center px-4 text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
            媒体加载失败
          </div>
        )}

        {state === "ready" && media.kind === "image" && (
          <div className="group relative">
            <img
              src={src}
              alt={media.title || "图片"}
              className="h-auto max-h-[360px] w-full cursor-zoom-in object-contain"
              onClick={() => setOpen(true)}
            />
            {/* 定位交给 Tooltip 的 wrapper（span 作锚点），内层只负责外观 */}
            <Tooltip content="全屏查看" side="top" wrapperClassName="absolute right-2 top-2">
              <div
                onClick={() => setOpen(true)}
                className="grid h-7 w-7 cursor-pointer place-items-center rounded-sm bg-[var(--color-bg-panel)]/80 text-[var(--color-text-secondary)] opacity-0 shadow-[var(--shadow-md)] transition-opacity group-hover:opacity-100"
              >
                <Maximize2 size={13} />
              </div>
            </Tooltip>
          </div>
        )}

        {state === "ready" && media.kind === "video" && (
          <div className="group relative">
            <video src={src} controls className="max-h-[360px] w-full bg-[var(--color-bg-media)]" />
            <div className="pointer-events-none absolute inset-0 flex items-center justify-center transition-opacity group-hover:opacity-0">
              <div className="grid h-14 w-14 place-items-center rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-[var(--shadow-lg)]">
                <Play size={22} className="ml-0.5 text-[var(--color-text-primary)]" />
              </div>
            </div>
          </div>
        )}

        {state === "ready" && media.kind === "audio" && (
          <div className="flex items-center gap-3 p-3">
            <div className="grid h-10 w-10 shrink-0 place-items-center rounded-md bg-[var(--color-accent-gradient)]">
              <Volume2 size={18} className="text-white" />
            </div>
            <audio src={src} controls className="h-9 min-w-0 flex-1" />
          </div>
        )}
      </div>

      <AnimatePresence>
        {open && (
          <MediaViewer src={src} type={media.kind} fileName={media.title} onClose={() => setOpen(false)} />
        )}
      </AnimatePresence>
    </div>
  );
}
