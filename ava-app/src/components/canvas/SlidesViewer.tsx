import { useEffect, useRef, useState, useCallback } from "react";
import { filesApi } from "../../api/files";
import { Tooltip } from "../common/Tooltip";
import {
  AlertCircle,
  ChevronLeft,
  ChevronRight,
  FileText,
  Loader2,
  Maximize2,
  Minimize2,
  RefreshCw,
} from "lucide-react";
import type { PPTXPreviewer } from "pptx-preview/dist/previewer/PPTXPreviewer";

interface SlidesViewerProps {
  filePath?: string;
  content: string;
  title?: string;
  language?: string;
  /** 是否显示自带顶部工具栏（标题/刷新/全屏）。由外层 FileContent 提供工具栏时为 false；底部翻页控制栏不受影响。 */
  showToolbar?: boolean;
}

interface PreviewerOptions {
  renderer?: string;
  width?: number;
  height?: number;
  mode?: "list" | "slide";
}

type InitFn = (dom: HTMLElement, options: PreviewerOptions) => PPTXPreviewer;

export function SlidesViewer({ filePath, content, title, language, showToolbar = true }: SlidesViewerProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const previewerRef = useRef<PPTXPreviewer | null>(null);
  const renderTokenRef = useRef(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [currentSlide, setCurrentSlide] = useState(1);
  const [totalSlides, setTotalSlides] = useState(0);
  const [isFullscreen, setIsFullscreen] = useState(false);

  const base64ToArrayBuffer = useCallback((base64: string): ArrayBuffer => {
    const cleaned = base64.replace(/\s/g, "").replace(/[^A-Za-z0-9+/=]/g, "");
    const binaryString = atob(cleaned);
    const bytes = new Uint8Array(binaryString.length);
    for (let i = 0; i < binaryString.length; i++) {
      bytes[i] = binaryString.charCodeAt(i);
    }
    return bytes.buffer;
  }, []);

  const destroyPreviewer = useCallback(() => {
    if (previewerRef.current) {
      try {
        previewerRef.current.destroy();
      } catch {
        /* ignore */
      }
      previewerRef.current = null;
    }
    if (containerRef.current) {
      containerRef.current.innerHTML = "";
    }
  }, []);

  const hideBuiltinControls = useCallback((container: HTMLElement) => {
    const nextBtn = container.querySelector(".pptx-preview-wrapper-next");
    if (nextBtn) (nextBtn as HTMLElement).style.display = "none";

    const prevBtn = container.querySelector(".pptx-preview-wrapper-prev");
    if (prevBtn) (prevBtn as HTMLElement).style.display = "none";

    const pagination = container.querySelector(".pptx-preview-wrapper-pagination");
    if (pagination) (pagination as HTMLElement).style.display = "none";
  }, []);

  // 等待容器获得有效尺寸（布局可能尚未完成）
  const waitForContainerSize = useCallback(
    (container: HTMLElement, token: number): Promise<{ width: number; height: number } | null> => {
      return new Promise((resolve) => {
        const MAX_RETRIES = 30;
        let attempts = 0;

        const check = () => {
          if (token !== renderTokenRef.current) {
            resolve(null);
            return;
          }
          const width = container.clientWidth;
          const height = container.clientHeight;
          if (width > 0 && height > 0) {
            resolve({ width, height });
            return;
          }
          attempts++;
          if (attempts >= MAX_RETRIES) {
            resolve(null);
            return;
          }
          requestAnimationFrame(check);
        };
        requestAnimationFrame(check);
      });
    },
    [],
  );

  const renderPptx = useCallback(
    async (base64: string, token: number) => {
      if (!containerRef.current) return;

      destroyPreviewer();
      setLoading(true);
      setError(null);

      try {
        if (!base64 || base64.length === 0) {
          throw new Error("文件内容为空");
        }

        const mod = await import("pptx-preview");
        const init = mod.init as InitFn;

        if (token !== renderTokenRef.current) return;

        const container = containerRef.current;

        // 等待容器获得有效尺寸，避免布局未完成时渲染失败
        const size = await waitForContainerSize(container, token);
        if (!size) {
          throw new Error("容器尺寸无效，请等待页面加载完成后重试");
        }
        if (token !== renderTokenRef.current) return;

        const previewer = init(container, {
          width: size.width,
          height: size.height,
          mode: "slide",
        });

        if (token !== renderTokenRef.current) {
          try {
            previewer.destroy();
          } catch {
            /* ignore */
          }
          return;
        }

        previewerRef.current = previewer;

        const arrayBuffer = base64ToArrayBuffer(base64);
        if (!arrayBuffer || arrayBuffer.byteLength === 0) {
          throw new Error("文件内容转换失败");
        }

        // pptx-preview 内部可能因 slide 数据缺失抛出 undefined 访问错误，
        // 用 try-catch 包裹并提供友好提示
        try {
          await previewer.preview(arrayBuffer);
        } catch (previewErr) {
          const innerMsg = previewErr instanceof Error ? previewErr.message : String(previewErr);
          // 常见的库内部错误：读取 background/fill 等属性失败
          if (innerMsg.includes("undefined") || innerMsg.includes("reading")) {
            throw new Error("PPTX 文件结构不完整或包含不支持的元素，请尝试用系统应用打开");
          }
          throw previewErr;
        }

        if (token !== renderTokenRef.current) return;

        setTotalSlides(previewer.slideCount || 0);
        setCurrentSlide((previewer.currentIndex || 0) + 1);
        hideBuiltinControls(container);
      } catch (err) {
        if (token !== renderTokenRef.current) return;
        console.error("Failed to render pptx:", err);
        const errMsg = err instanceof Error ? err.message : String(err);
        setError(`幻灯片渲染失败：${errMsg}`);
        destroyPreviewer();
      } finally {
        if (token === renderTokenRef.current) {
          setLoading(false);
        }
      }
    },
    [base64ToArrayBuffer, destroyPreviewer, hideBuiltinControls, waitForContainerSize],
  );

  // 初次渲染
  useEffect(() => {
    if (!content || !containerRef.current) return;

    const token = ++renderTokenRef.current;
    renderPptx(content, token);

    return () => {
      renderTokenRef.current++;
      destroyPreviewer();
    };
  }, [content, renderPptx, destroyPreviewer]);

  // 监听容器尺寸变化（文件树折叠/展开、窗口缩放等），重新渲染以自适应宽度
  useEffect(() => {
    if (!content) return;
    const container = containerRef.current;
    if (!container) return;

    let resizeTimer: ReturnType<typeof setTimeout> | null = null;
    let lastWidth = container.clientWidth;
    let lastHeight = container.clientHeight;

    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const { width: newWidth, height: newHeight } = entry.contentRect;
      // 过滤微小抖动（< 2px）
      if (Math.abs(newWidth - lastWidth) < 2 && Math.abs(newHeight - lastHeight) < 2) return;
      lastWidth = newWidth;
      lastHeight = newHeight;

      // 防抖：避免连续 resize 时频繁重渲染
      if (resizeTimer) clearTimeout(resizeTimer);
      resizeTimer = setTimeout(() => {
        const token = ++renderTokenRef.current;
        renderPptx(content, token);
      }, 200);
    });

    observer.observe(container);
    return () => {
      observer.disconnect();
      if (resizeTimer) clearTimeout(resizeTimer);
    };
  }, [content, renderPptx]);

  useEffect(() => {
    const handleFullscreenChange = () => {
      setIsFullscreen(!!document.fullscreenElement);
    };
    document.addEventListener("fullscreenchange", handleFullscreenChange);
    return () => {
      document.removeEventListener("fullscreenchange", handleFullscreenChange);
    };
  }, []);

  const handlePrev = () => {
    if (!previewerRef.current) return;
    previewerRef.current.renderPreSlide();
    setCurrentSlide(previewerRef.current.currentIndex + 1);
  };

  const handleNext = () => {
    if (!previewerRef.current) return;
    previewerRef.current.renderNextSlide();
    setCurrentSlide(previewerRef.current.currentIndex + 1);
  };

  const handleGoto = (index: number) => {
    if (!previewerRef.current) return;
    const target = Math.max(1, Math.min(totalSlides, index));
    previewerRef.current.renderSingleSlide(target - 1);
    setCurrentSlide(target);
  };

  const handleRefresh = async () => {
    if (!filePath) return;
    const token = ++renderTokenRef.current;
    try {
      const newBase64 = (await filesApi.readBase64(filePath)).base64;
      await renderPptx(newBase64, token);
    } catch (err) {
      if (token === renderTokenRef.current) {
        setError(`刷新失败：${err instanceof Error ? err.message : String(err)}`);
      }
    }
  };

  const handleToggleFullscreen = () => {
    if (!containerRef.current) return;
    if (!document.fullscreenElement) {
      containerRef.current.requestFullscreen().catch(() => {});
    } else {
      document.exitFullscreen();
    }
  };

  const fileName = filePath?.split(/[\\/]/).pop() || title || "演示文稿";

  return (
    <div className="flex h-full w-full flex-col bg-[var(--color-bg-app)] theme-transition">
      {/* 顶部工具栏 */}
      {showToolbar && (
      <div className="flex h-10 shrink-0 items-center justify-between gap-3 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-app)] px-3 theme-transition">
        <div className="flex min-w-0 items-center gap-2">
          <div className="p-1.5 rounded-sm bg-[var(--color-bg-hover)]">
            <FileText size={14} className="text-[var(--color-accent)]" />
          </div>
          <div className="flex min-w-0 flex-col">
            <Tooltip content={fileName} variant="multiline" side="bottom" wrapperClassName="block min-w-0">
              <span className="block w-full truncate text-13 font-semibold text-[var(--color-text-primary)]">
                {fileName}
              </span>
            </Tooltip>
            <span className="text-11 font-medium tracking-wide text-[var(--color-text-tertiary)] opacity-70">
              {(language || "pptx").toUpperCase()} · {totalSlides > 0 ? `${totalSlides} 张幻灯片` : "加载中"}
            </span>
          </div>
        </div>

        <div className="flex items-center gap-1">
          <Tooltip content="刷新" side="bottom">
            <button
              onClick={handleRefresh}
              aria-label="刷新"
              className="flex items-center gap-1.5 px-2 py-1.5 rounded-sm text-12 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] transition-colors"
            >
              <RefreshCw size={14} className={loading ? "animate-spin" : ""} />
              <span>刷新</span>
            </button>
          </Tooltip>
          <Tooltip content={isFullscreen ? "退出全屏" : "全屏预览"} side="bottom">
            <button
              onClick={handleToggleFullscreen}
              aria-label={isFullscreen ? "退出全屏" : "全屏预览"}
              className="p-1.5 rounded-sm text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] transition-colors"
            >
              {isFullscreen ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
            </button>
          </Tooltip>
        </div>
      </div>
      )}

      {/* 幻灯片主体 */}
      <div className="relative min-h-0 flex-1 overflow-hidden bg-[var(--color-bg-app)] theme-transition">
        {loading && (
          <div className="absolute inset-0 z-20 flex flex-col items-center justify-center gap-3 bg-[var(--color-bg-app)]">
            <Loader2 className="w-10 h-10 animate-spin text-[var(--color-accent)]" />
            <p className="text-sm font-semibold text-[var(--color-text-secondary)]">正在渲染幻灯片...</p>
          </div>
        )}

        {error ? (
          <div className="flex h-full flex-col items-center justify-center gap-4 px-8 text-center">
            <AlertCircle size={48} className="text-[var(--color-warning)] opacity-80" />
            <div className="max-w-md">
              <h4 className="mb-2 text-lg font-semibold text-[var(--color-text-primary)]">幻灯片渲染失败</h4>
              <p className="text-13 text-[var(--color-text-tertiary)]">{error}</p>
            </div>
          </div>
        ) : (
          <div ref={containerRef} className="h-full w-full slides-viewer-container" />
        )}
      </div>

      {/* 底部控制栏 - 始终保留 h-10 空间，避免 loading 切换导致容器高度变化触发 ResizeObserver 循环 */}
      {!error && totalSlides > 0 && (
        <div
          className={`flex h-10 shrink-0 items-center justify-center gap-3 border-t border-[var(--color-border-default)] bg-[var(--color-bg-sidebar)] px-3 theme-transition ${
            loading ? "pointer-events-none opacity-40" : ""
          }`}
        >
          <Tooltip content="上一张" side="top">
            <button
              onClick={handlePrev}
              disabled={loading || currentSlide <= 1}
              aria-label="上一张"
              className="p-1.5 rounded-sm text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-40 disabled:hover:bg-transparent transition-colors"
            >
              <ChevronLeft size={18} />
            </button>
          </Tooltip>

          <div className="flex items-center gap-1 text-12 text-[var(--color-text-secondary)]">
            <input
              type="number"
              min={1}
              max={totalSlides}
              value={currentSlide}
              disabled={loading}
              onChange={(e) => {
                const val = parseInt(e.target.value, 10);
                if (!isNaN(val)) handleGoto(val);
              }}
              className="w-12 field-xs px-1.5 py-0.5 text-center text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] disabled:opacity-50"
            />
            <span className="text-[var(--color-text-tertiary)]">/ {totalSlides}</span>
          </div>

          <Tooltip content="下一张" side="top">
            <button
              onClick={handleNext}
              disabled={loading || currentSlide >= totalSlides}
              aria-label="下一张"
              className="p-1.5 rounded-sm text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-40 disabled:hover:bg-transparent transition-colors"
            >
              <ChevronRight size={18} />
            </button>
          </Tooltip>
        </div>
      )}

      <style dangerouslySetInnerHTML={{ __html: `
        .slides-viewer-container {
          display: flex;
          align-items: center;
          justify-content: center;
          overflow: hidden;
          width: 100%;
          height: 100%;
          position: relative;
          background: var(--color-bg-canvas);
        }
        .slides-viewer-container > .pptx-preview-wrapper {
          width: 100% !important;
          height: 100% !important;
          background: transparent !important;
          display: flex;
          align-items: center;
          justify-content: center;
        }
        /* 隐藏 pptx-preview 自带的翻页按钮和页码 */
        .slides-viewer-container .pptx-preview-wrapper-next,
        .slides-viewer-container .pptx-preview-wrapper-prev,
        .slides-viewer-container .pptx-preview-wrapper-pagination {
          display: none !important;
        }
        /* 幻灯片卡片样式 */
        .slides-viewer-container .pptx-preview-slide-wrapper {
          box-shadow: 0 8px 30px -6px rgba(0, 0, 0, 0.25) !important;
          position: absolute !important;
          left: 50% !important;
          top: 50% !important;
          transform: translate(-50%, -50%) !important;
        }
      ` }} />
    </div>
  );
}
