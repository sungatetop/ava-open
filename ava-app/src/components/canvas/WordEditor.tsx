import { useEffect, useRef, useState } from "react";
import { FileText, Loader2, AlertCircle, RefreshCw } from "lucide-react";
import { filesApi } from "../../api/files";
import { Tooltip } from "../common/Tooltip";
import { renderAsync } from "docx-preview";

interface WordEditorProps {
  filePath?: string;
  content: string; // Base64 content
  onSave?: () => void;
  /** 是否显示自带工具栏（标题/刷新/保存）。由外层 FileContent 提供工具栏时为 false。 */
  showToolbar?: boolean;
}

/**
 * Word 文档查看器（docx-preview 渲染 .docx）。
 * content 为经 /v1/files/base64 加载的 base64 字符串。
 */
export function WordEditor({ filePath, content, onSave, showToolbar = true }: WordEditorProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const isDocx = (filePath || "").toLowerCase().endsWith(".docx");

  const renderDocx = async (base64Data: string) => {
    if (!containerRef.current) return;
    setIsLoading(true);
    setError(null);

    try {
      const binaryString = atob(base64Data);
      const bytes = new Uint8Array(binaryString.length);
      for (let i = 0; i < binaryString.length; i++) {
        bytes[i] = binaryString.charCodeAt(i);
      }

      // docx-preview rendering
      containerRef.current.innerHTML = "";
      await renderAsync(bytes, containerRef.current, undefined, {
        className: "docx-viewer",
        inWrapper: false, // Set to false to avoid library wrapper
        ignoreWidth: false,
        ignoreHeight: false,
        debug: false,
      });
    } catch (err) {
      console.error("Failed to render docx:", err);
      setError("文档渲染失败，请尝试在外部应用中打开。");
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    if (content) renderDocx(content);
     
  }, [filePath, content]);

  const handleRefresh = async () => {
    if (!filePath) return;
    try {
      const newContent = (await filesApi.readBase64(filePath)).base64;
      renderDocx(newContent);
    } catch (err) {
      console.error("Failed to refresh content:", err);
    }
  };

  const fileName = filePath?.split(/[\\/]/).pop() || "Word 文档";

  return (
    <div className="flex h-full w-full flex-col bg-[var(--color-bg-app)] theme-transition overflow-hidden">
      {/* 工具栏 — 与 SlidesViewer/SpreadsheetViewer 统一规范 */}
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
              {(isDocx ? "docx" : "doc").toUpperCase()} · Word 文档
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
              <RefreshCw size={14} className={isLoading ? "animate-spin" : ""} />
              <span>刷新</span>
            </button>
          </Tooltip>
          {onSave && (
            <Tooltip content="保存" side="bottom">
              <button
                onClick={onSave}
                aria-label="保存"
                className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-sm text-12 font-semibold bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] transition-colors"
              >
                <span>保存</span>
              </button>
            </Tooltip>
          )}
        </div>
      </div>
      )}

      {/* 旧版 .doc 兼容性提示 */}
      {!isDocx && (
        <div className="flex shrink-0 items-center justify-center gap-2 border-b border-[var(--color-warning-muted)] bg-[var(--color-warning-subtle)] px-3 py-1.5 text-11 font-medium text-[var(--color-warning)] theme-transition">
          <AlertCircle size={12} />
          <span>旧版 .doc 格式兼容性有限，建议另存为 .docx 以获得最佳预览效果。</span>
        </div>
      )}

      {/* 文档预览区 */}
      <div className="flex min-h-0 flex-1 justify-center overflow-auto bg-[var(--color-bg-app)] p-4 md:p-8 theme-transition">
        <div className="relative flex w-full max-w-5xl flex-col items-center">
          {isLoading && (
            <div className="absolute inset-0 z-20 flex flex-col items-center justify-center gap-3 bg-[var(--color-bg-app)]">
              <Loader2 className="h-10 w-10 animate-spin text-[var(--color-accent)]" />
              <p className="text-sm font-semibold text-[var(--color-text-secondary)]">正在渲染文档...</p>
            </div>
          )}

          {error ? (
            <div className="flex h-full flex-col items-center justify-center gap-4 px-8 text-center">
              <AlertCircle size={48} className="text-[var(--color-warning)] opacity-80" />
              <div className="max-w-md">
                <h4 className="mb-2 text-lg font-semibold text-[var(--color-text-primary)]">文档渲染失败</h4>
                <p className="text-13 text-[var(--color-text-tertiary)]">{error}</p>
              </div>
            </div>
          ) : (
            <div className="docx-container w-full bg-white" ref={containerRef} />
          )}
        </div>
      </div>

      {/* eslint-disable-next-line ava-style/no-raw-hex, ava-style/no-1px-border -- Word 文档渲染样式：docx 预览内容固定用色与描边（slate 系），独立于应用主题 */}
      <style dangerouslySetInnerHTML={{ __html: `
        .docx-viewer {
          padding: 20px !important;
          margin: 0 !important;
          background: white !important;
          width: 100% !important;
          display: flex !important;
          flex-direction: column !important;
          align-items: center !important;
        }
        .docx-wrapper {
          background: white !important;
          padding: 0 !important;
          margin: 0 !important;
          width: 100% !important;
          display: flex !important;
          flex-direction: column !important;
          align-items: center !important;
        }
        .docx {
          background: white !important;
          box-shadow: 0 10px 25px -5px rgba(0, 0, 0, 0.1), 0 8px 10px -6px rgba(0, 0, 0, 0.1) !important;
          margin-bottom: 30px !important;
          border: 1px solid #e2e8f0 !important;
          width: 100% !important;
          max-width: 816px !important; /* A4 width */
          padding: 0px 0px !important;
          min-height: 1056px !important;
        }
        /* Handle internal sections if docx-preview uses them for pages */
        .docx section {
          background: white !important;
          box-shadow: 0 10px 25px -5px rgba(0, 0, 0, 0.1) !important;
          margin-bottom: 2rem !important;
          padding: 4rem !important;
          border: 1px solid #e2e8f0 !important;
          width: 816px !important;
          min-height: 1056px !important;
        }
      ` }} />
    </div>
  );
}
