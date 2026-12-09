import React, { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { motion, AnimatePresence } from "framer-motion";
import { SPRING_DRAG } from "../../constants/motion";
import { Download, ZoomIn, ZoomOut, X, Play, Pause } from "lucide-react";
import { filesApi } from "../../api/files";
import { useNativeOverlayStore } from "../../store/nativeOverlayStore";
import { Tooltip } from "./Tooltip";

interface MediaViewerProps {
  src: string;
  type: "image" | "video" | "audio";
  fileName?: string;
  onClose?: () => void;
}

/** 依据扩展名推断 MIME 类型（用于本地文件 base64 预览）。 */
function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", flac: "audio/flac", aac: "audio/aac",
  };
  return map[ext] || "application/octet-stream";
}

/** 解析展示源：data/http/asset 直用；本地路径经 /v1/files/base64 读取为 data URL。 */
function resolveSrc(src: string, fileName?: string): Promise<string> {
  if (
    src.startsWith("data:") ||
    src.startsWith("http") ||
    src.startsWith("blob:") ||
    src.startsWith("asset:") ||
    src.startsWith("tauri:")
  ) {
    return Promise.resolve(src);
  }
  return filesApi
    .readBase64(src)
    .then((res) => `data:${mimeFromName(fileName || src)};base64,${res.base64}`)
    .catch(() => filesApi.staticUrl(src));
}

/** 全屏媒体查看器：图片支持缩放，视频/音频内联播放。 */
export const MediaViewer: React.FC<
  MediaViewerProps & { /** 预览内下载回调（主流 IM：下载入口收进全屏查看器）。 */
    onDownload?: () => void;
  }
> = ({ src, type, fileName, onClose, onDownload }) => {
  const [mediaSrc, setMediaSrc] = useState("");
  const [scale, setScale] = useState(1);
  const pushNativeOverlay = useNativeOverlayStore((s) => s.push);
  const popNativeOverlay = useNativeOverlayStore((s) => s.pop);

  // 打开期间隐藏 Tauri 原生 Webview（原生层恒在 DOM 之上，会盖住本查看器）。
  useEffect(() => {
    pushNativeOverlay();
    return () => popNativeOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    let cancelled = false;
    resolveSrc(src, fileName).then((s) => {
      if (!cancelled) setMediaSrc(s);
    });
    return () => {
      cancelled = true;
    };
  }, [src, fileName]);

  const handleZoom = (delta: number) => setScale((prev) => Math.min(Math.max(0.5, prev + delta), 5));
  const reset = () => setScale(1);

  return createPortal(
    <AnimatePresence>
      <div
        className="fixed inset-0 z-[var(--z-modal-backdrop)] flex items-center justify-center overflow-hidden"
        onWheel={(e) => {
          if (type === "image") {
            e.preventDefault();
            handleZoom(e.deltaY > 0 ? -0.15 : 0.15);
          }
        }}
      >
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onClick={onClose}
          className="absolute inset-0 bg-[var(--overlay-backdrop-strong)] theme-transition"
        />

        {/* 控制栏 */}
        <div className="absolute top-5 right-5 z-[var(--z-modal)] flex items-center gap-2">
          {type === "image" && (
            <div className="flex items-center gap-1 rounded-md border border-white/15 bg-[var(--color-bg-scrim)] p-1">
              <Tooltip content="缩小" side="top">
                <button onClick={() => handleZoom(-0.25)} aria-label="缩小" className="p-1.5 text-white/80 hover:text-white">
                  <ZoomOut size={18} />
                </button>
              </Tooltip>
              <Tooltip content="放大" side="top">
                <button onClick={() => handleZoom(0.25)} aria-label="放大" className="p-1.5 text-white/80 hover:text-white">
                  <ZoomIn size={18} />
                </button>
              </Tooltip>
              <Tooltip content="重置" side="top">
                <button onClick={reset} aria-label="重置" className="px-2 text-xs font-semibold text-white/80 hover:text-white">
                  100%
                </button>
              </Tooltip>
            </div>
          )}
          {onDownload && (
            <Tooltip content="下载" side="top">
              <button
                onClick={onDownload}
                aria-label="下载"
                className="rounded-md border border-white/15 bg-[var(--color-bg-scrim)] p-2 text-white/80 hover:text-white"
              >
                <Download size={18} />
              </button>
            </Tooltip>
          )}
          <Tooltip content="关闭" side="top">
            <button
              onClick={onClose}
              aria-label="关闭"
              className="rounded-md border border-white/15 bg-[var(--color-bg-scrim)] p-2 text-white/80 hover:text-white"
            >
              <X size={18} />
            </button>
          </Tooltip>
        </div>

        {/* 媒体内容：解析完成前不渲染媒体元素（避免空 src 触发浏览器重复加载告警）。
            容器 pointer-events-none 放行点击（否则全屏层会盖住右上角控制栏），
            媒体元素本身恢复 pointer-events-auto。 */}
        <div className="pointer-events-none relative z-[var(--z-modal)] flex h-full w-full items-center justify-center p-8">
          {type === "image" &&
            (mediaSrc ? (
              <motion.img
                src={mediaSrc}
                alt={fileName || "图片"}
                initial={{ opacity: 0, scale: 0.9 }}
                animate={{ opacity: 1, scale }}
                exit={{ opacity: 0, scale: 0.9 }}
                transition={SPRING_DRAG}
                className="pointer-events-auto max-h-[90vh] max-w-[90vw] rounded-md object-contain shadow-2xl"
                onClick={(e) => e.stopPropagation()}
              />
            ) : (
              <span className="pointer-events-none text-13 text-white/60">加载中...</span>
            ))}

          {type === "video" &&
            (mediaSrc ? (
              <motion.video
                src={mediaSrc}
                controls
                autoPlay
                initial={{ opacity: 0, scale: 0.9 }}
                animate={{ opacity: 1, scale: 1 }}
                exit={{ opacity: 0, scale: 0.9 }}
                className="pointer-events-auto max-h-[90vh] max-w-[90vw] rounded-md shadow-2xl"
                onClick={(e) => e.stopPropagation()}
              />
            ) : (
              <span className="pointer-events-none text-13 text-white/60">加载中...</span>
            ))}

          {type === "audio" && mediaSrc && <AudioPlayer src={mediaSrc} fileName={fileName} />}
        </div>
      </div>
    </AnimatePresence>,
    document.body
  );
};

/** 全屏音频播放器（内联播放控制）。 */
function AudioPlayer({ src, fileName }: { src: string; fileName?: string }) {
  const [isPlaying, setIsPlaying] = useState(false);
  const [current, setCurrent] = useState(0);
  const [duration, setDuration] = useState(0);
  const audioRef = React.useRef<HTMLAudioElement>(null);

  const toggle = () => {
    const audio = audioRef.current;
    if (!audio) return;
    if (isPlaying) audio.pause();
    else void audio.play();
    setIsPlaying(!isPlaying);
  };

  const format = (t: number) => {
    const m = Math.floor(t / 60);
    const s = Math.floor(t % 60);
    return `${m}:${s.toString().padStart(2, "0")}`;
  };

  return (
    <motion.div
      initial={{ opacity: 0, y: 20 }}
      animate={{ opacity: 1, y: 0 }}
      exit={{ opacity: 0, y: 20 }}
      className="pointer-events-auto w-[360px] rounded-lg border border-white/15 bg-[var(--color-bg-scrim-strong)] p-6"
      onClick={(e) => e.stopPropagation()}
    >
      <div className="mb-4 text-center">
        <div className="mx-auto mb-3 flex h-16 w-16 items-center justify-center rounded-xl bg-[var(--color-accent-gradient)]">
          <Play size={26} className="ml-0.5 text-white" />
        </div>
        <p className="mx-auto max-w-[260px] truncate text-sm font-medium text-white">{fileName || "音频文件"}</p>
      </div>

      <input
        type="range"
        min={0}
        max={duration || 100}
        value={current}
        onChange={(e) => {
          const audio = audioRef.current;
          const t = parseFloat(e.target.value);
          if (audio) audio.currentTime = t;
          setCurrent(t);
        }}
        className="w-full cursor-pointer"
      />
      <div className="mt-1 flex justify-between text-xs text-white/60">
        <span>{format(current)}</span>
        <span>{format(duration)}</span>
      </div>

      <div className="mt-4 flex justify-center">
        <button
          onClick={toggle}
          aria-label={isPlaying ? "暂停" : "播放"}
          className="flex h-12 w-12 items-center justify-center rounded-full bg-white text-[var(--color-accent)] hover:bg-white/90"
        >
          {isPlaying ? <Pause size={22} /> : <Play size={22} className="ml-0.5" />}
        </button>
      </div>

      <audio
        ref={audioRef}
        src={src}
        preload="metadata"
        onTimeUpdate={(e) => setCurrent(e.currentTarget.currentTime)}
        onLoadedMetadata={(e) => setDuration(e.currentTarget.duration)}
        onEnded={() => setIsPlaying(false)}
      />
    </motion.div>
  );
}

MediaViewer.displayName = "MediaViewer";
