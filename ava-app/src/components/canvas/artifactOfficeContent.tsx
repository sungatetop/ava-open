import { Artifact } from "../../types/canvas";
import { Table } from "lucide-react";
import { LoadFallback, MediaLoading } from "./artifactLoaders";
import { useLoadableBase64, usePdfObjectUrl } from "./artifactLoadHooks";
import { SpreadsheetViewer } from "./SpreadsheetViewer";
import { SlidesViewer } from "./SlidesViewer";
import { WordEditor } from "./WordEditor";

export function PdfContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
  const { src, state } = usePdfObjectUrl(artifact.content, workspacePath);

  if (state === "loading") return <MediaLoading label="正在加载 PDF…" />;
  if (state === "error") return <LoadFallback label="PDF 加载失败" />;

  return (
    <iframe
      title={artifact.title}
      src={src}
      className="h-full w-full border-0 bg-white"
    />
  );
}

/** 尝试把 content 解析为 JSON 表格数据（数组或 {rows,columns}）。 */
function tryParseTable(content: string): unknown[][] | null {
  try {
    const parsed: unknown = JSON.parse(content);
    if (Array.isArray(parsed) && parsed.every((row) => Array.isArray(row))) {
      return parsed as unknown[][];
    }
    if (
      parsed &&
      typeof parsed === "object" &&
      Array.isArray((parsed as { rows?: unknown }).rows)
    ) {
      return (parsed as { rows: unknown[][] }).rows;
    }
    return null;
  } catch {
    return null;
  }
}

/** JSON 表格降级渲染（无 xlsx 二进制时的内联数据预览）。 */
function JsonTableContent({ rows }: { rows: unknown[][] }) {
  const cols = Math.max(0, ...rows.map((row) => row.length));

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-3 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-4 py-3">
        <Table size={18} className="text-[var(--tone-green)]" />
        <p className="text-sm text-[var(--color-text-secondary)]">电子表格（表格预览）</p>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-4">
        <div className="overflow-auto rounded-md border border-[var(--color-border-default)]">
          <table className="w-full border-collapse text-13">
            <tbody>
              {rows.map((row, r) => (
                <tr key={r} className={r === 0 ? "bg-[var(--color-bg-hover)]" : ""}>
                  {Array.from({ length: cols }).map((_, c) => (
                    <td
                      key={c}
                      className="border border-[var(--color-border-default)] px-3 py-1.5 text-[var(--color-text-primary)]"
                    >
                      {String(row[c] ?? "")}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}

export function SpreadsheetContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
  // 内联 JSON 表格数据：直接降级渲染
  const rows = tryParseTable(artifact.content);
  if (rows) return <JsonTableContent rows={rows} />;

  const ext = (artifact.filePath?.split(".").pop() || artifact.language || "").toLowerCase();
  const isCsv = ext === "csv" || ext === "tsv";

  // CSV/TSV：content 由 openArtifact 预读为文本，直接解析。
  if (isCsv) {
    if (!artifact.content || artifact.content.trim() === "") {
      return <LoadFallback label="电子表格内容为空" />;
    }
    return (
      <SpreadsheetViewer
        filePath={artifact.filePath}
        content={artifact.content}
        language={ext}
        title={artifact.title}
        showToolbar={showToolbar}
      />
    );
  }

  // xlsx/xls：content 为本地路径时经 base64 加载，否则直接使用。
  const { payload, state } = useLoadableBase64(artifact.content, workspacePath);
  if (state === "loading") return <MediaLoading label="正在加载电子表格…" />;
  if (state === "error") return <LoadFallback label="电子表格加载失败" />;
  return (
    <SpreadsheetViewer
      filePath={artifact.filePath}
      content={payload}
      language={ext}
      title={artifact.title}
      showToolbar={showToolbar}
    />
  );
}

export function SlidesContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
  const { payload, state } = useLoadableBase64(artifact.content, workspacePath);
  if (state === "loading") return <MediaLoading label="正在加载幻灯片…" />;
  if (state === "error") return <LoadFallback label="幻灯片加载失败" />;

  return (
    <SlidesViewer
      filePath={artifact.filePath}
      content={payload}
      language={artifact.language}
      title={artifact.title}
      showToolbar={showToolbar}
    />
  );
}

export function WordContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
  const { payload, state } = useLoadableBase64(artifact.content, workspacePath);
  if (state === "loading") return <MediaLoading label="正在加载文档…" />;
  if (state === "error") return <LoadFallback label="文档加载失败" />;

  return <WordEditor filePath={artifact.filePath} content={payload} showToolbar={showToolbar} />;
}
