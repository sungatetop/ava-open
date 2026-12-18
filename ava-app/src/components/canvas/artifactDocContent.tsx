import { useMemo } from "react";
import { Artifact } from "../../types/canvas";
import { filesApi } from "../../api/files";
import { normalizePath } from "../../utils/asset";
import { Markdown } from "../common/Markdown";
import { useServeToken } from "../../hooks/useServeToken";
import { MonacoCanvasEditor } from "./MonacoCanvasEditor";

export function CodeContent({ artifact }: { artifact: Artifact }) {
  return (
    <pre className="h-full overflow-auto p-4 text-13 leading-relaxed">
      <code className="font-mono text-[var(--color-text-primary)] whitespace-pre">{artifact.content}</code>
    </pre>
  );
}

/** 可编辑代码编辑器（文件编辑模式用）。 */
export function CodeEditor({ content, language, onChange }: { content: string; language?: string; onChange: (v: string) => void }) {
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

export function HtmlContent({ artifact, workspacePath }: { artifact: Artifact; workspacePath?: string }) {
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

export function MarkdownContent({ artifact }: { artifact: Artifact }) {
  return (
    <div className="h-full overflow-auto p-6">
      <Markdown content={artifact.content} className="markdown-prose--canvas mx-auto max-w-[860px]" />
    </div>
  );
}

export function TextContent({ artifact }: { artifact: Artifact }) {
  return (
    <div className="h-full overflow-auto p-4">
      <pre className="whitespace-pre-wrap text-13 text-[var(--color-text-primary)]">{artifact.content}</pre>
    </div>
  );
}
