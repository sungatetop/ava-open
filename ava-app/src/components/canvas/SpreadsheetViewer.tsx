import { useEffect, useMemo, useRef, useState } from "react";
import * as XLSX from "xlsx";
import { filesApi } from "../../api/files";
import { Tooltip } from "../common/Tooltip";
import {
  AlertCircle,
  ChevronLeft,
  ChevronRight,
  Loader2,
  RefreshCw,
  Table,
} from "lucide-react";

interface SpreadsheetViewerProps {
  filePath?: string;
  content: string; // xlsx/xls: base64；csv/tsv: 文本
  language?: string; // 扩展名，用于区分解析方式
  title?: string;
  /** 是否显示自带工具栏（标题/工作表切换/刷新）。由外层 FileContent 提供工具栏时为 false。 */
  showToolbar?: boolean;
}

/**
 * 表格文件预览组件（xlsx/xls/xlsm/csv/tsv）
 * xlsx 走 base64 → Uint8Array → XLSX.read(array)
 * csv/tsv 走文本 → XLSX.read(string)
 */
export function SpreadsheetViewer({ filePath, content, language, title, showToolbar = true }: SpreadsheetViewerProps) {
  const [workbook, setWorkbook] = useState<XLSX.WorkBook | null>(null);
  const [activeSheet, setActiveSheet] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);

  // 将 content 解析为 WorkBook
  const parseWorkbook = (raw: string, ext?: string): XLSX.WorkBook => {
    if (ext === "csv" || ext === "tsv") {
      // 文本通道：直接按字符串解析，TSV 用制表符分隔
      return XLSX.read(raw, { type: "string", raw: false, FS: ext === "tsv" ? "\t" : "," });
    }
    // 二进制通道：base64 → Uint8Array
    const binary = atob(raw);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return XLSX.read(bytes, { type: "array" });
  };

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    try {
      const wb = parseWorkbook(content, language);
      if (cancelled) return;
      setWorkbook(wb);
      setActiveSheet(0);
    } catch (e) {
      if (cancelled) return;
      setError(`表格解析失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      if (!cancelled) setLoading(false);
    }
    return () => {
      cancelled = true;
    };
     
  }, [content, language]);

  // 当前 sheet 的 HTML 表格
  const sheetHtml = useMemo(() => {
    if (!workbook) return "";
    const sheetName = workbook.SheetNames[activeSheet];
    if (!sheetName) return "";
    const sheet = workbook.Sheets[sheetName];
    if (!sheet) return "";
    return XLSX.utils.sheet_to_html(sheet, { editable: false });
  }, [workbook, activeSheet]);

  const handleRefresh = async () => {
    if (!filePath) return;
    setLoading(true);
    setError(null);
    try {
      const ext = String(filePath).split(".").pop()?.toLowerCase() || "";
      let raw: string;
      if (ext === "csv" || ext === "tsv") {
        raw = (await filesApi.read(filePath)).content;
      } else {
        raw = (await filesApi.readBase64(filePath)).base64;
      }
      const wb = parseWorkbook(raw, ext);
      setWorkbook(wb);
      setActiveSheet(0);
    } catch (e) {
      setError(`刷新失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setLoading(false);
    }
  };

  const sheetCount = workbook?.SheetNames.length ?? 0;
  const currentSheetName = workbook?.SheetNames[activeSheet] ?? "";

  return (
    <div className="flex h-full w-full flex-col bg-[var(--color-bg-app)] theme-transition">
      {/* 工具栏 */}
      {showToolbar && (
        <div className="flex h-10 shrink-0 items-center justify-between gap-3 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-app)] px-3 theme-transition">
        <div className="flex min-w-0 items-center gap-2">
          <div className="p-1.5 rounded-sm bg-[var(--color-bg-hover)]">
            <Table size={14} className="text-[var(--color-accent)]" />
          </div>
          <div className="flex min-w-0 flex-col">
            <Tooltip content={title} variant="multiline" side="bottom" wrapperClassName="block min-w-0">
              <span className="block w-full truncate text-13 font-semibold text-[var(--color-text-primary)]">
                {title || filePath?.split(/[\\/]/).pop() || "表格"}
              </span>
            </Tooltip>
            <span className="text-11 font-medium tracking-wide text-[var(--color-text-tertiary)] opacity-70">
              {(language || "").toUpperCase()} ·{" "}
              {sheetCount > 0 ? `${currentSheetName} (${activeSheet + 1}/${sheetCount})` : "-"}
            </span>
          </div>
        </div>

        <div className="flex items-center gap-1">
          {sheetCount > 1 && (
            <>
              <Tooltip content="上一张工作表" side="bottom">
                <button
                  onClick={() => setActiveSheet((i) => Math.max(0, i - 1))}
                  disabled={activeSheet === 0}
                  aria-label="上一张工作表"
                  className="p-1.5 rounded-sm text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-40 disabled:hover:bg-transparent transition-colors"
                >
                  <ChevronLeft size={16} />
                </button>
              </Tooltip>
              <Tooltip content="下一张工作表" side="bottom">
                <button
                  onClick={() => setActiveSheet((i) => Math.min(sheetCount - 1, i + 1))}
                  disabled={activeSheet >= sheetCount - 1}
                  aria-label="下一张工作表"
                  className="p-1.5 rounded-sm text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-40 disabled:hover:bg-transparent transition-colors"
                >
                  <ChevronRight size={16} />
                </button>
              </Tooltip>
            </>
          )}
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
        </div>
      </div>
      )}

      {/* 表格内容 */}
      <div className="min-h-0 flex-1 overflow-auto bg-[var(--color-bg-app)] theme-transition">
        {loading ? (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-[var(--color-text-tertiary)]">
            <Loader2 className="h-10 w-10 animate-spin text-[var(--color-accent)]" />
            <span className="text-sm font-semibold text-[var(--color-text-secondary)]">正在解析表格...</span>
          </div>
        ) : error ? (
          <div className="flex h-full flex-col items-center justify-center gap-4 px-8 text-center">
            <AlertCircle size={48} className="text-[var(--color-warning)] opacity-80" />
            <div className="max-w-md">
              <h4 className="mb-2 text-lg font-semibold text-[var(--color-text-primary)]">表格渲染失败</h4>
              <p className="text-13 text-[var(--color-text-tertiary)]">{error}</p>
            </div>
          </div>
        ) : (
          <div
            ref={containerRef}
            className="spreadsheet-viewer p-4"
            dangerouslySetInnerHTML={{ __html: sheetHtml }}
          />
        )}
      </div>

      <style dangerouslySetInnerHTML={{ __html: `
        .spreadsheet-viewer table {
          border-collapse: collapse;
          width: 100%;
          font-size: 12px;
          font-family: var(--font-mono);
          background: var(--color-bg-panel);
        }
        .spreadsheet-viewer td,
        .spreadsheet-viewer th {
          border: var(--hairline) solid var(--color-border-default);
          padding: 4px 8px;
          white-space: nowrap;
          max-width: 400px;
          overflow: hidden;
          text-overflow: ellipsis;
          color: var(--color-text-primary);
        }
        .spreadsheet-viewer th {
          background: var(--color-bg-hover);
          font-weight: 600;
          position: sticky;
          top: 0;
          z-index: 1;
        }
        .spreadsheet-viewer tr:nth-child(even) td {
          background: var(--color-bg-sidebar);
        }
        .spreadsheet-viewer tr:hover td {
          background: var(--color-bg-hover);
        }
      ` }} />
    </div>
  );
}
