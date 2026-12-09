import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Files, Maximize2, X, AlertTriangle, FileText, Table, Save, Eye, Edit2, VideoOff } from "lucide-react";
import { Artifact } from "../../types/canvas";
import { Tooltip } from "../common/Tooltip";
import { filesApi } from "../../api/files";
import { normalizePath } from "../../utils/asset";
import { Markdown } from "../common/Markdown";
import { useServeToken } from "../../hooks/useServeToken";
import { MonacoCanvasEditor } from "./MonacoCanvasEditor";
import { SpreadsheetViewer } from "./SpreadsheetViewer";
import { SlidesViewer } from "./SlidesViewer";
import { WordEditor } from "./WordEditor";
import { FileEditorView } from "./FileEditorView";
import { CreativeCanvasView } from "../creative/CreativeCanvasView";
import { CanvasChatView } from "./CanvasChatView";
import { ButlerWorkbench } from "../butler/ButlerWorkbench";
import { AgentTeamPanelArtifact } from "../agent-team/AgentTeamPanelArtifact";
import { GroupPanelArtifact } from "../group/GroupPanelArtifact";
import { WorkPanelArtifact } from "../chat/workpanel/WorkPanelArtifact";
import { TerminalPanel } from "./TerminalPanel";
import { GitView } from "./GitView";
import { BrowserView } from "../browser/BrowserView";
import { fileTypeTone, toneClass } from "../../constants/iconTones";
import { OpenWithButton } from "./OpenWithMenu";

interface ArtifactContentProps {
  artifact: Artifact | null;
  /** 工作区根路径（透传给 FileContent 的读写与外部打开） */
  workspacePath?: string;
  /** 上层有遮罩（如新增标签下拉菜单）时为 true，BrowserView 会隐藏原生 webview 避免遮挡菜单。 */
  isOverlayBlocked?: boolean;
}

/**
 * 判断 content 是否为可直接加载的 URL（http/data/blob 开头）。
 * 否则视为本地路径，需要经后端 base64 API 加载。
 */
function isRemoteOrDataUrl(content: string): boolean {
  return /^(https?:\/\/|data:|blob:)/i.test(content.trim());
}

/**
 * 判断字符串是否为 base64 内容（含可选 data: 前缀）。
 * 长度阈值避免把短路径误判为 base64。
 */
function isBase64Like(s: string): boolean {
  const t = s.trim();
  if (!t) return false;
  const body = t.startsWith("data:") ? t.split(",").slice(1).join(",") : t;
  if (!body) return false;
  return body.length >= 16 && /^[A-Za-z0-9+/=\s]+$/.test(body);
}

/** 剥离 data URI 前缀，返回纯 base64。 */
function stripDataPrefix(s: string): string {
  return s.startsWith("data:") ? s.split(",").slice(1).join(",") : s;
}

/**
 * 解析二进制工件 content 为纯 base64 payload：
 * - 已是 base64 / data URI 直接使用；
 * - 否则视为本地路径，经 /v1/files/base64 加载。
 */
function useLoadableBase64(content: string, workspacePath?: string): {
  payload: string;
  state: "loading" | "ready" | "error";
} {
  const [payload, setPayload] = useState<string>(content);
  const [state, setState] = useState<"loading" | "ready" | "error">("ready");

  useEffect(() => {
    const trimmed = content.trim();
    if (!trimmed) {
      setState("error");
      return;
    }
    if (isRemoteOrDataUrl(trimmed) || isBase64Like(trimmed)) {
      setPayload(stripDataPrefix(trimmed));
      setState("ready");
      return;
    }
    let cancelled = false;
    setState("loading");
    filesApi
      .readBase64(trimmed, workspacePath)
      .then((res) => {
        if (cancelled) return;
        setPayload(res.base64);
        setState("ready");
      })
      .catch(() => {
        if (cancelled) return;
        setState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [content, workspacePath]);

  return { payload, state };
}

/**
 * 将工件 content 解析为可加载的 src：
 * - 远端/内联 URL 直接使用；
 * - 本地路径经 /v1/files/serve/{token}/* 镜像端点流式服务（Range 断点续播、MIME 推断、
 *   渐进加载，不整读进内存——媒体（音视频/图片/PDF）一律禁走 base64 data URI）。
 *   不走 /v1/files/raw：<img>/<video>/<audio> 跨源加载无法携带 X-Ava-Token 请求头，
 *   会被登录门禁 401（JSON 响应），进而被 Chromium ORB 拦截（ERR_BLOCKED_BY_ORB）；
 *   serve 端点 token 内嵌 URL、免登录门禁，MIME/Range 语义与 raw 一致。
 * token 未就绪时保持 loading（模块级缓存，仅首访多一跳）。
 */
function useLoadableSrc(content: string, workspacePath?: string): { src: string; state: "loading" | "ready" | "error" } {
  const serveToken = useServeToken();
  return useMemo(() => {
    const trimmed = content.trim();
    if (!trimmed || isRemoteOrDataUrl(trimmed)) return { src: trimmed, state: "ready" as const };
    const abs = normalizePath(trimmed, workspacePath ?? "");
    if (!abs) return { src: "", state: "error" as const };
    if (!serveToken) return { src: "", state: "loading" as const };
    return { src: filesApi.serveUrl(abs, serveToken), state: "ready" as const };
  }, [content, workspacePath, serveToken]);
}

function CodeContent({ artifact }: { artifact: Artifact }) {
  return (
    <pre className="h-full overflow-auto p-4 text-13 leading-relaxed">
      <code className="font-mono text-[var(--color-text-primary)] whitespace-pre">{artifact.content}</code>
    </pre>
  );
}

/** 可编辑代码编辑器（文件编辑模式用）。 */
function CodeEditor({ content, language, onChange }: { content: string; language?: string; onChange: (v: string) => void }) {
  return (
    <div className="h-full">
      <MonacoCanvasEditor
        value={content}
        language={language}
        readOnly={false}
        onChange={(v) => onChange(v ?? "")}
      />
    </div>
  );
}

/**
 * 为 HTML 预览构造 `<base href>`：指向该文件所在目录的镜像 URL。
 *
 * `srcDoc` 文档的 base URL 是 `about:srcdoc`，`<script src="./app.js">` 会被
 * 解析成 `about:srcdoc/app.js` 而必然失败。注入 base 后，相对引用（js/css/
 * 图片/CSS 内 url()/动态 import）由浏览器按目录自然拼接，无需改写 HTML 内容。
 * 解析不出绝对路径（纯内联生成的 HTML）时返回 null，保持原样。
 */
function htmlBaseHref(filePath: string | undefined, workspacePath: string | undefined, token: string): string | null {
  if (!filePath) return null;
  const abs = normalizePath(filePath, workspacePath ?? "");
  if (!abs) return null;
  const dir = abs.replace(/[\\/][^\\/]*$/, "");
  if (!dir || dir === abs) return null;
  return `${filesApi.serveUrl(dir, token)}/`;
}

/** 把 `<base>` 注入 HTML 文档（已有 base 时不重复注入）。 */
function withBaseHref(html: string, baseHref: string | null): string {
  if (!baseHref || /<base\s/i.test(html)) return html;
  const tag = `<base href="${baseHref}">`;
  if (/<head[^>]*>/i.test(html)) return html.replace(/<head[^>]*>/i, (m) => `${m}${tag}`);
  if (/<html[^>]*>/i.test(html)) return html.replace(/<html[^>]*>/i, (m) => `${m}<head>${tag}</head>`);
  return `<!doctype html><html><head>${tag}</head><body>${html}</body></html>`;
}

function HtmlContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
  // 镜像 token：serve 端点对沙箱 iframe（Origin: null）放行后的唯一门禁。
  const serveToken = useServeToken();
  const srcDoc = useMemo(() => {
    const baseHref = serveToken ? htmlBaseHref(artifact.filePath, workspacePath, serveToken) : null;
    const html = artifact.content;
    // 完整文档（含 <html>/<head>）直接注入 base；片段则包一层再注入。
    if (/<html[\s>]/i.test(html) || /<head[\s>]/i.test(html)) return withBaseHref(html, baseHref);
    return withBaseHref(`<!doctype html><html><body>${html}</body></html>`, baseHref);
  }, [artifact.content, artifact.filePath, workspacePath, serveToken]);

  return (
    <iframe
      title={artifact.title}
      srcDoc={srcDoc}
      className="h-full w-full border-0 bg-white"
      sandbox="allow-scripts"
    />
  );
}

function MarkdownContent({ artifact }: { artifact: Artifact }) {
  return (
    <div className="h-full overflow-auto p-6">
      <Markdown content={artifact.content} className="markdown-prose--canvas mx-auto max-w-[860px]" />
    </div>
  );
}

function TextContent({ artifact }: { artifact: Artifact }) {
  return (
    <div className="h-full overflow-auto p-4">
      <pre className="whitespace-pre-wrap text-13 text-[var(--color-text-primary)]">{artifact.content}</pre>
    </div>
  );
}

/** 通用加载失败提示。 */
function LoadFallback({ label }: { label: string }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 p-6 text-center">
      <AlertTriangle size={28} className="text-[var(--color-text-tertiary)]" />
      <p className="text-sm text-[var(--color-text-secondary)]">{label}</p>
      <p className="text-12 text-[var(--color-text-tertiary)]">无法从本地路径加载该文件</p>
    </div>
  );
}

/** 媒体加载状态容器。 */
function MediaLoading({ label }: { label: string }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 p-6 text-center">
      <p className="text-sm text-[var(--color-text-secondary)]">{label}</p>
    </div>
  );
}

function ImageContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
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

function VideoContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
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

function AudioContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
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

/**
 * 解析 PDF 预览源：
 * - http/blob URL 直接使用；
 * - 本地路径经 /v1/files/serve/{token}/* 镜像端点流式服务（Chromium 内置 PDF 查看器
 *   可直接加载 http URL，免 base64 整读 + Blob 内存副本；不走 raw 端点的原因同
 *   useLoadableSrc——iframe 跨源加载带不上 X-Ava-Token 头，401 响应被 ORB 拦截）；
 * - data: URI 经 atob 转 Blob URL（内置 PDF 查看器不支持 data: URI）。
 */
function usePdfObjectUrl(content: string, workspacePath?: string): {
  src: string;
  state: "loading" | "ready" | "error";
} {
  const serveToken = useServeToken();
  const [src, setSrc] = useState<string>("");
  const [state, setState] = useState<"loading" | "ready" | "error">("loading");

  useEffect(() => {
    const trimmed = content.trim();
    if (!trimmed) {
      setState("error");
      return;
    }
    if (!trimmed.startsWith("data:")) {
      if (isRemoteOrDataUrl(trimmed)) {
        setSrc(trimmed);
        setState("ready");
        return;
      }
      const abs = normalizePath(trimmed, workspacePath ?? "");
      if (!abs || !serveToken) {
        setSrc("");
        setState("loading");
        return;
      }
      setSrc(filesApi.serveUrl(abs, serveToken));
      setState("ready");
      return;
    }
    // data: URI → Blob URL（内置 PDF 查看器不支持 data: URI）。
    let objectUrl: string | null = null;
    setState("loading");
    try {
      const bin = atob(stripDataPrefix(trimmed));
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
      setSrc(objectUrl);
      setState("ready");
    } catch {
      setState("error");
    }
    return () => {
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [content, workspacePath, serveToken]);

  return { src, state };
}

function PdfContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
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

function SpreadsheetContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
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

function SlidesContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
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

function WordContent({ artifact, workspacePath, showToolbar = true }: { artifact: Artifact; workspacePath?: string; showToolbar?: boolean }) {
  const { payload, state } = useLoadableBase64(artifact.content, workspacePath);
  if (state === "loading") return <MediaLoading label="正在加载文档…" />;
  if (state === "error") return <LoadFallback label="文档加载失败" />;

  return <WordEditor filePath={artifact.filePath} content={payload} showToolbar={showToolbar} />;
}

/**
 * 从文件系统打开的文件（含 filePath 的文本类 artifact）：
 * 顶部工具栏（预览/编辑切换、外部打开、保存）+ 内容区。
 * 二进制文件（图片等）传 `binary`：隐藏编辑/保存，恒为预览模式。
 */
function FileContent({
  artifact,
  workspacePath,
  binary = false,
  render,
}: {
  artifact: Artifact;
  workspacePath?: string;
  /** 二进制文件：内容不可编辑（content 仅为路径），隐藏预览/编辑切换与保存。 */
  binary?: boolean;
  render: (content: string, mode: "preview" | "edit", onChange: (v: string) => void) => React.ReactNode;
}) {
  const [mode, setMode] = useState<"preview" | "edit">("preview");
  const [content, setContent] = useState(artifact.content);
  const [edited, setEdited] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // artifact 身份/内容变化时在渲染期同步重置本地态。
  // 不能用 effect：effect 在提交后才执行，会先渲染一帧「新工具栏 + 旧内容」，
  // 造成切换文件（tab 切换 / 文件树单击原地替换）时的内容混入；
  // 渲染期 setState 会先完成重置再提交，保证工具栏与内容同帧一致。
  const identity = `${artifact.id}\u0000${artifact.content}`;
  const [prevIdentity, setPrevIdentity] = useState(identity);
  if (prevIdentity !== identity) {
    setPrevIdentity(identity);
    setContent(artifact.content);
    setEdited(false);
    setMode("preview");
    setError(null);
  }

  const saveFile = async () => {
    if (!artifact.filePath) return;
    setSaving(true);
    setError(null);
    try {
      await filesApi.write(artifact.filePath, content, workspacePath);
      setEdited(false);
    } catch (e) {
      setError(`保存失败: ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const onChange = (v: string) => {
    setContent(v);
    setEdited(true);
  };

  return (
    <div className="h-full flex flex-col bg-[var(--color-bg-app)]">
      {/* 工具栏 */}
      <div className="h-10 px-3 flex items-center justify-between gap-3 border-b border-[var(--color-border-default)] shrink-0 theme-transition">
        <div className="flex min-w-0 items-center gap-2">
          <FileText
            size={15}
            className={`shrink-0 ${toneClass(fileTypeTone(artifact.filePath || artifact.title || "")).icon}`}
          />
          <span className="truncate text-13 font-medium text-[var(--color-text-primary)]">
            {artifact.filePath || artifact.title}
          </span>
          {edited && <span className="shrink-0 text-[var(--color-accent)]">●</span>}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!binary && (
            <>
              <Tooltip content="预览" side="bottom">
                <button
                  onClick={() => setMode("preview")}
                  aria-label="预览"
                  aria-pressed={mode === "preview"}
                  className={`grid h-7 w-7 place-items-center rounded-md text-12 transition-colors ${
                    mode === "preview"
                      ? "bg-[var(--color-bg-active)] text-[var(--color-text-primary)] border border-[var(--color-border-default)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  <Eye size={14} />
                </button>
              </Tooltip>
              <Tooltip content="编辑" side="bottom">
                <button
                  onClick={() => setMode("edit")}
                  aria-label="编辑"
                  aria-pressed={mode === "edit"}
                  className={`grid h-7 w-7 place-items-center rounded-md text-12 transition-colors ${
                    mode === "edit"
                      ? "bg-[var(--color-bg-active)] text-[var(--color-text-primary)] border border-[var(--color-border-default)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  <Edit2 size={14} />
                </button>
              </Tooltip>
            </>
          )}
          {artifact.filePath && (
            <OpenWithButton variant="toolbar" filePath={artifact.filePath} workspacePath={workspacePath} />
          )}
          {!binary && (
            <Tooltip content={saving ? "保存中..." : "保存"} side="bottom">
              <button
                onClick={saveFile}
                disabled={saving || !edited}
                aria-label={saving ? "保存中" : "保存"}
                className="grid h-7 w-7 place-items-center rounded-md text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-40"
              >
                <Save size={14} />
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      {error && (
        <div className="px-4 py-2 text-xs text-[var(--color-error)] border-b border-[var(--color-border-default)] bg-[var(--color-error-subtle)]">
          {error}
        </div>
      )}

      {/* 文件树打开时预读失败（超大 / 非 UTF-8 / 不存在）：直接给出失败提示，
          否则会显示一个空编辑器，看起来像"文件打开后没有内容"。 */}
      {artifact.loadFailed && (
        <div className="flex-1 min-h-0">
          <LoadFallback label={`无法打开 ${artifact.title}`} />
        </div>
      )}

      {/* 文件树已上提为 CanvasView 级常驻侧板（WorkspaceTreePanel），此处仅渲染内容。 */}
      {!artifact.loadFailed && (
        <div className="flex-1 min-h-0 overflow-hidden">
          {render(content, mode, onChange)}
        </div>
      )}
    </div>
  );
}

function EmptyState() {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 bg-[var(--color-bg-app)] theme-transition">
      <Files size={32} className="text-[var(--color-text-tertiary)]" />
      <p className="text-sm text-[var(--color-text-secondary)]">工作台</p>
      <p className="text-12 text-[var(--color-text-tertiary)]">
        内容面板由 ava-server 边车提供（薄壳架构）
      </p>
    </div>
  );
}

/**
 * 渲染 artifact 的真实内容（按类型分派）。
 * 内容由 ava-server 提供并写入 artifact.content。
 */
export function ArtifactContent({ artifact, workspacePath, isOverlayBlocked = false }: ArtifactContentProps) {
  if (!artifact) return <EmptyState />;

  switch (artifact.type) {
    case "html":
      // 从文件系统打开的文件：带工具栏（预览/编辑/保存/打开所在文件夹）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? <HtmlContent artifact={{ ...artifact, content }} workspacePath={workspacePath} /> : <CodeEditor content={content} language={artifact.language} onChange={onChange} />
            }
          />
        );
      }
      return <HtmlContent artifact={artifact} workspacePath={workspacePath} />;
    case "markdown":
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? <MarkdownContent artifact={{ ...artifact, content }} /> : <CodeEditor content={content} language={artifact.language} onChange={onChange} />
            }
          />
        );
      }
      return <MarkdownContent artifact={artifact} />;
    case "diff":
      // 重型差异编辑器：对比 original 与 modified
      return (
        <MonacoCanvasEditor
          isDiff
          original={artifact.originalContent ?? ""}
          modified={artifact.modifiedContent ?? artifact.content}
          language={artifact.language}
        />
      );
    case "code":
    case "react":
      // 重型只读代码编辑器
      if (artifact.type === "code" && artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, _mode, onChange) => <CodeEditor content={content} language={artifact.language} onChange={onChange} />}
          />
        );
      }
      return (
        <MonacoCanvasEditor
          value={artifact.content}
          language={artifact.language}
          readOnly
        />
      );
    case "text":
    case "file":
      // 未识别扩展名的真实文件（带 filePath）：按纯文本打开。
      // 只有「没有 filePath 的占位 artifact」（工具栏新建的「文件」标签）才渲染工作台首页，
      // 否则任何未知扩展名都会静默退化成首页，看起来像"文件打不开"。
      if (artifact.type === "file" && artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, _mode, onChange) => <CodeEditor content={content} language={artifact.language} onChange={onChange} />}
          />
        );
      }
      if (artifact.type === "file") {
        // 无具体文件的占位 artifact：渲染工作台首页（文件树见 CanvasView 常驻侧板）。
        return <FileEditorView />;
      }
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content) => <TextContent artifact={{ ...artifact, content }} />}
          />
        );
      }
      return <CodeContent artifact={artifact} />;
    case "terminal":
      return <TerminalPanel workspacePath={workspacePath} />;
    case "review":
      return <GitView workspacePath={workspacePath} />;
    case "chat":
      return <CanvasChatView workspacePath={workspacePath} />;
    case "butler_workbench":
      // 管家工作台：作为 Canvas 的常驻标签页，内容为「最近会话 + 产物」两个列表。
      return <ButlerWorkbench />;
    case "agent_team_panel":
      // 智能体团队面板：由团队详情页打开，内容为运行上下文 / 成员 / 任务板 / 共识 + 系统运行状态。
      return <AgentTeamPanelArtifact />;
    case "group_panel":
      // 群面板：由群聊视图打开，内容为群成员 / 群文件（原右侧折叠面板纳入 Canvas）。
      return <GroupPanelArtifact />;
    case "work_panel":
      // 会话工作面板：todo 清单 + 链接/生成文件两个列表（有 todo 时自动打开）。
      return <WorkPanelArtifact />;
    case "browser":
      return <BrowserView layoutKey={artifact.id} isOverlayBlocked={isOverlayBlocked} leftInteractiveInset={8} />;
    case "image":
      // 从文件系统打开的图片：保留文件工作区工具栏（可打开文件树），预览模式展示图片。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <ImageContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <ImageContent artifact={artifact} workspacePath={workspacePath} />;
    case "video":
      // 从文件系统打开的视频：与图片一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <VideoContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <VideoContent artifact={artifact} workspacePath={workspacePath} />;
    case "audio":
      // 从文件系统打开的音频：与图片/视频一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <AudioContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <AudioContent artifact={artifact} workspacePath={workspacePath} />;
    case "pdf":
      // 从文件系统打开的 PDF：与图片/视频一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <PdfContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <PdfContent artifact={artifact} workspacePath={workspacePath} />;
    case "word":
      // 从文件系统打开的 Word 文档：挂文件工作区工具栏，隐藏 viewer 自带工具栏避免双栏。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <WordContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
            )}
          />
        );
      }
      return <WordContent artifact={artifact} workspacePath={workspacePath} />;
    case "spreadsheet":
      if (artifact.type === "spreadsheet" && artifact.filePath) {
        return (
          <FileContent
            artifact={artifact}
            workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? (
                <SpreadsheetContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
              ) : (
                <CodeEditor content={content} language={artifact.language} onChange={onChange} />
              )
            }
          />
        );
      }
      return <SpreadsheetContent artifact={artifact} workspacePath={workspacePath} />;
    case "slides":
      // 从文件系统打开的演示文稿：挂文件工作区工具栏，隐藏 viewer 自带工具栏避免双栏（底部翻页栏保留）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <SlidesContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
            )}
          />
        );
      }
      return <SlidesContent artifact={artifact} workspacePath={workspacePath} />;
    case "creative_canvas":
      return <CreativeCanvasView />;
    default:
      return <TextContent artifact={artifact} />;
  }
}
