import React, { useMemo, useState, useEffect, useRef } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { Copy, Check, Loader2, AlertTriangle } from "lucide-react";
import { useSessionArtifactStore, resolveSessionWorkspace } from "../../store/sessionArtifactStore";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { ErrorBoundary } from "./ErrorBoundary";
import { Tooltip } from "./Tooltip";
import { filesApi } from "../../api/files";
import { decodeFileUri } from "../../utils/artifactExtractor";
import "katex/dist/katex.min.css";

interface MarkdownProps {
  content: string;
  className?: string;
}

function CodeBlock({ language, code }: { language: string; code: string }) {
  const { copied, copyText } = useCopyFeedback();

  return (
    <div className="relative group/code my-2.5 overflow-hidden rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)]">
      <div className="flex items-center justify-between px-3 py-1.5 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-hover)]">
        <span className="text-11 font-medium text-[var(--color-text-tertiary)]">{language || "text"}</span>
        <Tooltip content="复制代码" side="top">
          <button
            onClick={() => void copyText(code)}
            aria-label="复制代码"
            className="p-1 rounded-sm text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] transition-colors"
          >
            {copied ? <Check size={13} className="text-[var(--color-success)]" /> : <Copy size={13} />}
          </button>
        </Tooltip>
      </div>
      <pre className="overflow-auto p-4 text-13 leading-relaxed">
        <code className="font-mono text-[var(--color-text-primary)]">{code}</code>
      </pre>
    </div>
  );
}

// --- Mermaid 图渲染 ---
// suppressErrorRendering: mermaid render() 失败时默认会把「Syntax error in text」
// 错误示意图直接 append 到 document.body（脱离 React 树），破坏整页布局；
// 关闭后失败仅抛异常，由 MermaidBlock 的 error 状态兜底展示。
let mermaidInitialized = false;
async function ensureMermaid() {
  if (mermaidInitialized) return;
  const mermaid = (await import("mermaid")).default;
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "loose",
    theme: "default",
    fontFamily: "var(--font-main)",
    suppressErrorRendering: true,
  });
  mermaidInitialized = true;
}

const MermaidBlock = React.memo(function MermaidBlock({ chart }: { chart: string }) {
  const [svg, setSvg] = useState("");
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");
  const { copied, copyText } = useCopyFeedback();
  const renderId = useRef(`mermaid-${Math.random().toString(36).slice(2, 10)}`);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        setStatus("loading");
        await ensureMermaid();
        const mermaid = (await import("mermaid")).default;
        const { svg: rendered } = await mermaid.render(renderId.current, chart);
        if (!cancelled) {
          setSvg(rendered);
          setStatus("ready");
        }
      } catch (err) {
        // 防御性清理：失败路径可能遗留与 renderId 同名的错误 SVG 节点于 body。
        document.getElementById(renderId.current)?.remove();
        if (!cancelled) {
          console.warn("Mermaid 渲染失败（可能语法错误）:", err);
          setStatus("error");
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [chart]);

  return (
    <div className="my-2.5 overflow-hidden rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)]">
      <div className="flex items-center justify-between px-3 py-1.5 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-hover)]">
        <span className="text-11 font-medium text-[var(--color-text-tertiary)]">mermaid</span>
        <Tooltip content="复制源码" side="top">
          <button
            onClick={() => void copyText(chart)}
            aria-label="复制源码"
            className="p-1 rounded-sm text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] transition-colors"
          >
            {copied ? <Check size={13} className="text-[var(--color-success)]" /> : <Copy size={13} />}
          </button>
        </Tooltip>
      </div>

      {status === "loading" && (
        <div className="flex items-center justify-center gap-2 p-6 text-[var(--color-text-tertiary)]">
          <Loader2 size={15} className="animate-spin" />
          <span className="text-xs">渲染中…</span>
        </div>
      )}

      {status === "error" && (
        <div className="p-5 text-center">
          <AlertTriangle size={16} className="mx-auto mb-2 text-[var(--color-warning)]" />
          <p className="text-sm font-medium text-[var(--color-text-secondary)]">Mermaid 语法错误</p>
          <pre className="mt-3 overflow-auto rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] p-3 text-left text-12 leading-relaxed">
            <code className="font-mono text-[var(--color-text-primary)]">{chart}</code>
          </pre>
        </div>
      )}

      {status === "ready" && (
        <div
          className="mermaid-render flex justify-center overflow-auto p-4 [&>svg]:max-w-full [&>svg]:h-auto"
          dangerouslySetInnerHTML={{ __html: svg }}
        />
      )}
    </div>
  );
});
MermaidBlock.displayName = "MermaidBlock";

// file:// URI 解码复用 artifactExtractor 的 decodeFileUri（与产物打开入口统一）。

// 默认 URL 净化会剥离非白名单协议（href 变空串，点击退化为整页刷新）：
// 放行 file://（文件引用）、data:（本地图片 base64）与 Windows 盘符绝对路径
// （C:/... 被 URL 解析视为未知协议 c: 而遭剥离）。
function allowFileUrlTransform(url: string): string {
  return /^(?:file:|data:|[A-Za-z]:)/i.test(url) ? url : defaultUrlTransform(url);
}

// 本地图片按扩展名推断 MIME：泛型 application/octet-stream 会被 Chromium 媒体管线拒绝。
const IMAGE_MIME: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  svg: "image/svg+xml",
  avif: "image/avif",
  ico: "image/x-icon",
};

/** 本地图片：file:// / 绝对路径直读，相对路径锚定会话工作区，经 /v1/files/base64 转 data URL。 */
const LocalImage = React.memo(function LocalImage({ src, alt }: { src: string; alt?: string }) {
  const [dataUrl, setDataUrl] = useState("");
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const path = src.startsWith("file://") ? decodeFileUri(src) : src;
    const isAbs = /^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(path);
    setDataUrl("");
    setFailed(false);
    filesApi
      .readBase64(path, isAbs ? undefined : resolveSessionWorkspace())
      .then((res) => {
        if (cancelled) return;
        const ext = path.includes(".") ? path.split(".").pop()!.toLowerCase() : "";
        setDataUrl(`data:${IMAGE_MIME[ext] ?? "image/png"};base64,${res.base64}`);
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [src]);

  if (failed) {
    return (
      <span className="inline-block rounded-xs border border-dashed border-[var(--color-border-strong)] px-2 py-1 text-12 text-[var(--color-text-tertiary)]">
        图片加载失败{alt ? `：${alt}` : ""}
      </span>
    );
  }
  if (!dataUrl) {
    return <Loader2 size={14} className="inline-block animate-spin text-[var(--color-text-tertiary)]" />;
  }
  return <img src={dataUrl} alt={alt ?? ""} loading="lazy" />;
});

// react-markdown 产出的 hast 会在块级兄弟节点之间插入纯换行文本节点（`</li>⏎<li>`
// 等，来自 mdast-util-to-hast 的默认 join）。thinking-prose 用 pre-wrap 保留 thinking
// 的原始软换行时，这些结构占位换行会被渲染成真实空行——列表项之间出现大量空白、
// 有序列表序号独占一行。这里在渲染层过滤纯空白文本子节点；真正的软换行都在文本
// 节点内部（如「标题:\n续行」），不受影响。
function filterStructuralWhitespace(children: React.ReactNode): React.ReactNode {
  return React.Children.toArray(children).filter(
    (child) => !(typeof child === "string" && /^\s*$/.test(child))
  );
}

export const Markdown: React.FC<MarkdownProps> = React.memo(({ content, className = "" }) => {
  const components = useMemo(
    () => ({
      li: ({ children, ...props }: any) => <li {...props}>{filterStructuralWhitespace(children)}</li>,
      ul: ({ children, ...props }: any) => <ul {...props}>{filterStructuralWhitespace(children)}</ul>,
      ol: ({ children, ...props }: any) => <ol {...props}>{filterStructuralWhitespace(children)}</ol>,
      a: ({ href, children }: any) => {
        // 文件引用：file:// URI 或绝对文件系统路径 → 点击在 Canvas 中打开
        const fileHref = href?.startsWith("file://")
          ? decodeFileUri(href)
          : href && /^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(href)
            ? href
            : undefined;
        if (fileHref) {
          return (
            <Tooltip content="在 Canvas 中打开" side="top" wrapperClassName="inline">
              <a
                href={href}
                onClick={(e) => {
                  e.preventDefault();
                  useSessionArtifactStore.getState().openFilePath(fileHref);
                }}
              >
                {children}
              </a>
            </Tooltip>
          );
        }
        return (
          <a
            href={href}
            target={href?.startsWith("http") ? "_blank" : undefined}
            rel={href?.startsWith("http") ? "noopener noreferrer" : undefined}
          >
            {children}
          </a>
        );
      },
      img: ({ src, alt, ...rest }: any) => {
        const raw = typeof src === "string" ? src : "";
        // http(s)/data 直接渲染；file:// 与绝对/相对本地路径经后端 base64 加载
        if (/^(?:https?:|data:)/i.test(raw)) {
          return <img src={raw} alt={alt ?? ""} {...rest} />;
        }
        return <LocalImage src={raw} alt={alt} />;
      },
      pre: (props: any) => props.children,
      code: ({ className: cls, children, ...props }: any) => {
        const match = /language-([\w-]+)/.exec(cls || "");
        const language = match?.[1]?.toLowerCase() || "";
        const codeContent = String(children).replace(/\n$/, "");
        const isBlock = codeContent.includes("\n") || !!language;

        // Mermaid 图：优先渲染为图表
        if (language === "mermaid") {
          return <MermaidBlock chart={codeContent} />;
        }

        if (isBlock) {
          return <CodeBlock language={language} code={codeContent} />;
        }
        return (
          <code className={cls} {...props}>
            {children}
          </code>
        );
      },
    }),
    []
  );

  return (
    <div className={`markdown-prose ${className}`}>
      <ErrorBoundary
        fallback={(err) => (
          <div className="flex items-center gap-2 rounded-sm border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] p-3 text-[var(--color-text-tertiary)]">
            <AlertTriangle size={14} className="shrink-0 text-[var(--color-warning)]" />
            <span className="text-12">内容渲染失败：{err.message}</span>
          </div>
        )}
      >
        <ReactMarkdown
          urlTransform={allowFileUrlTransform}
          remarkPlugins={[[remarkGfm, { singleTilde: false }], remarkMath]}
          rehypePlugins={[rehypeKatex]}
          components={components}
        >
          {content}
        </ReactMarkdown>
      </ErrorBoundary>
    </div>
  );
});

Markdown.displayName = "Markdown";
