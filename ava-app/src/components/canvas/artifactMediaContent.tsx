import { useRef, useState } from "react";
import { createPortal } from "react-dom";
import { FileText, Maximize2, VideoOff, X } from "lucide-react";
import { Artifact } from "../../types/canvas";
import { Tooltip } from "../common/Tooltip";
import { OpenWithButton } from "./OpenWithMenu";
import { LoadFallback, MediaLoading } from "./artifactLoaders";
import { useLoadableSrc } from "./artifactLoadHooks";

export function ImageContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
  const { src, state } = useLoadableSrc(artifact.content, workspacePath);
  const [fullscreen, setFullscreen] = useState(false);

  if (state === "loading") return <MediaLoading label="正在加载图片…" />;
  if (state === "error") return <LoadFallback label="图片加载失败" />;

  return (
    <div className="relative flex h-full w-full items-center justify-center overflow-auto bg-[var(--color-bg-panel)]">
      <img
        src={src}
        alt={artifact.title}
        className="max-h-full max-w-full object-contain"
      />
      <Tooltip content="放大查看" side="bottom">
        <button
          type="button"
          onClick={() => setFullscreen(true)}
          aria-label="放大查看"
          className="absolute right-3 top-3 grid h-8 w-8 place-items-center rounded-sm bg-[var(--color-bg-panel)] text-[var(--color-text-secondary)] shadow-[var(--shadow-md)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
        >
          <Maximize2 size={16} />
        </button>
      </Tooltip>
      {/* Portal 到 body：Canvas 容器是 z-0 堆叠上下文，浮层原地渲染会被主侧边栏（z-10）遮挡。 */}
      {fullscreen &&
        createPortal(
          <div
            className="fixed inset-0 z-[var(--z-modal)] flex items-center justify-center bg-[var(--overlay-backdrop-strong)] p-6"
            onClick={() => setFullscreen(false)}
          >
            <div className="absolute right-4 top-4 flex items-center gap-2">
              {artifact.filePath && (
                <OpenWithButton variant="overlay" filePath={artifact.filePath} workspacePath={workspacePath} />
              )}
              <Tooltip content="关闭" side="bottom">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setFullscreen(false);
                  }}
                  aria-label="关闭"
                  className="grid h-9 w-9 place-items-center rounded-sm bg-white/10 text-white transition-colors hover:bg-white/20"
                >
                  <X size={18} />
                </button>
              </Tooltip>
            </div>
            <img
              src={src}
              alt={artifact.title}
              className="max-h-full max-w-full object-contain"
              onClick={(event) => event.stopPropagation()}
            />
          </div>,
          document.body,
        )}
    </div>
  );
}

export function VideoContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
  const { src, state } = useLoadableSrc(artifact.content, workspacePath);
  const [fullscreen, setFullscreen] = useState(false);
  const videoRef = useRef<HTMLVideoElement>(null);
  // 记录发生播放错误的 src：浏览器不支持的容器/编码（mkv/avi 等）不产生网络错误，
  // 只有 video 元素的 error 事件可感知；按 src 记录使加载源变化时自动恢复重试。
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const playbackError = src !== null && failedSrc === src;

  if (state === "loading") return <MediaLoading label="正在加载视频…" />;
  if (state === "error") return <LoadFallback label="视频加载失败" />;

  if (playbackError) {
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-3 bg-[var(--color-bg-panel)] p-6 text-center">
        <VideoOff size={28} className="text-[var(--color-text-quaternary)]" />
        <div className="text-[var(--color-text-secondary)]">当前浏览器不支持此视频格式</div>
        {artifact.filePath && (
          <OpenWithButton filePath={artifact.filePath} workspacePath={workspacePath} />
        )}
      </div>
    );
  }

  return (
    <div className="relative flex h-full w-full items-center justify-center bg-[var(--color-bg-panel)] p-4">
      <video
        ref={videoRef}
        src={src}
        controls
        onError={() => setFailedSrc(src)}
        className="max-h-full max-w-full rounded-md bg-[var(--color-bg-media)]"
      />
      <Tooltip content="放大播放" side="bottom">
        <button
          type="button"
          onClick={() => {
            // 暂停内联播放，避免浮层自动播放时出现双重声音。
            videoRef.current?.pause();
            setFullscreen(true);
          }}
          aria-label="放大播放"
          className="absolute right-3 top-3 grid h-8 w-8 place-items-center rounded-sm bg-[var(--color-bg-panel)] text-[var(--color-text-secondary)] shadow-[var(--shadow-md)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
        >
          <Maximize2 size={16} />
        </button>
      </Tooltip>
      {/* Portal 到 body：同图片浮层，避免被 z-0 堆叠上下文压在侧边栏之下。 */}
      {fullscreen &&
        createPortal(
          <div
            className="fixed inset-0 z-[var(--z-modal)] flex items-center justify-center bg-[var(--overlay-backdrop-strong)] p-6"
            onClick={() => setFullscreen(false)}
          >
            <div className="absolute right-4 top-4 flex items-center gap-2">
              {artifact.filePath && (
                <OpenWithButton variant="overlay" filePath={artifact.filePath} workspacePath={workspacePath} />
              )}
              <Tooltip content="关闭" side="bottom">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setFullscreen(false);
                  }}
                  aria-label="关闭"
                  className="grid h-9 w-9 place-items-center rounded-sm bg-white/10 text-white transition-colors hover:bg-white/20"
                >
                  <X size={18} />
                </button>
              </Tooltip>
            </div>
            <video
              src={src}
              controls
              autoPlay
              className="max-h-full max-w-full rounded-md bg-[var(--color-bg-media)]"
              onClick={(event) => event.stopPropagation()}
            />
          </div>,
          document.body,
        )}
    </div>
  );
}

export function AudioContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
  const { src, state } = useLoadableSrc(artifact.content, workspacePath);

  if (state === "loading") return <MediaLoading label="正在加载音频…" />;
  if (state === "error") return <LoadFallback label="音频加载失败" />;

  return (
    <div className="flex h-full w-full flex-col items-center justify-center gap-4 bg-[var(--color-bg-panel)] p-6">
      <AudioLinesIcon />
      <audio src={src} controls className="w-full max-w-lg" />
    </div>
  );
}

function AudioLinesIcon() {
  return (
    <div className="grid h-16 w-16 place-items-center rounded-full bg-[var(--color-bg-hover)] text-[var(--color-accent)]">
      <FileText size={24} />
    </div>
  );
}
