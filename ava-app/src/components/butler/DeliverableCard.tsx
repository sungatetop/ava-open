/**
 * 交付物预览卡片（管家在对话里发来的文件），替代纯文件气泡：
 *
 * - 头部：类型徽标 + 文件名 + 悬浮「工作台」提示；
 * - 缩略区：Markdown 前置属性与正文摘录 / 图片与视频内联 / HTML 静态缩略
 *   （sandbox 无脚本的 iframe 缩小铺满）/ 其余类型给类型提示；
 * - 点击整卡在 Canvas 工作台打开完整产物——复用 `openFilePath`，与文件树、
 *   工作台「产物」区同一入口与同一套预览器。
 */

import { useEffect, useMemo, useState } from "react";
import { ArrowUpRight } from "lucide-react";

import { filesApi } from "../../api/files";
import { useServeToken } from "../../hooks/useServeToken";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { getAssetUrl } from "../../utils/asset";
import { sessionArtifactFromPath } from "../../utils/artifactExtractor";
import { Tooltip } from "../common/Tooltip";

/** 缩略区高度（px）：固定高度让对话流节奏稳定，完整内容交给工作台。 */
const PREVIEW_H = 168;

/** 文本摘录上限（字符）。 */
const EXCERPT_MAX = 420;

/** 前置属性最多展示条数（超出折叠，避免卡片被头信息占满）。 */
const META_MAX = 5;

/** HTML 缩略：以固定逻辑宽度渲染后整体缩放，模拟「页面缩略图」。 */
const HTML_THUMB_WIDTH = 1000;
const HTML_THUMB_SCALE = 0.37;

/** 缩略形态。 */
type PreviewKind = "image" | "video" | "text" | "html" | "none";

/** 绝对路径（盘符 / UNC / 根斜杠）：镜像 URL 只对绝对路径成立。 */
function isAbsoluteFSPath(path: string): boolean {
  return /^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(path);
}

/** 拆出 Markdown 前置属性（`---` 包裹）与正文；无前置属性时 meta 为空。 */
function splitFrontmatter(text: string): {
  meta: Array<[string, string]>;
  body: string;
} {
  const m = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?/.exec(text);
  if (!m) return { meta: [], body: text };
  const meta: Array<[string, string]> = [];
  for (const line of m[1].split(/\r?\n/)) {
    const idx = line.indexOf(":");
    if (idx <= 0) continue;
    meta.push([line.slice(0, idx).trim(), line.slice(idx + 1).trim()]);
  }
  return { meta, body: text.slice(m[0].length) };
}

/** 文本类内容做轻量展示（前置属性 key-value + 正文摘录）。 */
function TextPreview({ text }: { text: string }) {
  const { meta, body } = useMemo(() => splitFrontmatter(text), [text]);
  return (
    <div className="flex flex-col gap-1 px-3 py-2.5">
      {meta.slice(0, META_MAX).map(([k, v]) => (
        <div key={k} className="flex gap-2 text-11 leading-relaxed">
          <span className="w-[68px] shrink-0 truncate text-[var(--color-text-tertiary)]">{k}</span>
          <span className="min-w-0 flex-1 line-clamp-2 text-[var(--color-text-secondary)]">{v}</span>
        </div>
      ))}
      {body.trim() ? (
        <div className="line-clamp-5 whitespace-pre-wrap break-words text-11 leading-relaxed text-[var(--color-text-tertiary)]">
          {body.trim().slice(0, EXCERPT_MAX)}
        </div>
      ) : null}
    </div>
  );
}

export function DeliverableCard({ path }: { path: string }) {
  const artifact = useMemo(() => sessionArtifactFromPath(path), [path]);
  // 镜像 token：serve 端点对 Origin: null 放行后的唯一门禁，未就绪回退 raw 端点。
  const serveToken = useServeToken();
  const name = artifact?.name ?? path;
  const ext = name.includes(".") ? name.split(".").pop()!.toUpperCase().slice(0, 4) : "FILE";

  const kind: PreviewKind = useMemo(() => {
    const type = artifact?.type;
    if (type === "image") return "image";
    if (type === "video") return "video";
    if (type === "html") return "html";
    if (type && ["markdown", "code", "text", "react", "spreadsheet"].includes(type)) return "text";
    return "none";
  }, [artifact?.type]);

  // 文本类缩略：按绝对路径直读（与工作台预读同一端点），失败降级为纯类型卡。
  const [text, setText] = useState<string | null>(null);
  const [loading, setLoading] = useState(kind === "text");
  useEffect(() => {
    if (kind !== "text") return;
    let cancelled = false;
    setLoading(true);
    filesApi
      .read(path)
      .then((res) => {
        if (!cancelled) setText(res.content);
      })
      .catch(() => {
        if (!cancelled) setText(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [kind, path]);

  const open = () => useSessionArtifactStore.getState().openFilePath(path);

  return (
    <Tooltip content="在工作台中打开" side="top" wrapperClassName="block w-full max-w-[380px]">
      <div
        role="button"
        tabIndex={0}
        onClick={open}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            open();
          }
        }}
        className="group flex w-full max-w-[380px] cursor-pointer flex-col overflow-hidden rounded-sm border border-[var(--color-border-subtle)] bg-[var(--butler-bubble-other-bg)] text-[var(--butler-bubble-other-text)] shadow-[var(--butler-bubble-shadow)] transition-[filter] hover:brightness-[0.98]"
      >
        <div className="flex items-center gap-2 px-3 py-2">
          <span className="flex size-6 shrink-0 items-center justify-center rounded-xs bg-[var(--color-bg-hover)] text-9 font-semibold text-[var(--color-text-secondary)]">
            {ext}
          </span>
          <span className="min-w-0 flex-1 truncate text-12">{name}</span>
          <span className="flex shrink-0 items-center gap-0.5 text-10 text-[var(--color-text-tertiary)] opacity-0 transition-opacity group-hover:opacity-100">
            工作台
            <ArrowUpRight size={11} />
          </span>
        </div>

        <div
          className="relative overflow-hidden border-t border-[var(--color-border-subtle)] bg-[var(--color-bg-input)]"
          style={{ height: PREVIEW_H }}
        >
          {kind === "image" ? (
            <img
              src={getAssetUrl(path)}
              alt={name}
              className="size-full object-cover"
              draggable={false}
            />
          ) : kind === "video" ? (
            <video
              src={getAssetUrl(path)}
              preload="metadata"
              muted
              className="size-full object-cover"
            />
          ) : kind === "html" ? (
            // 绝对路径走 /v1/files/serve 镜像 URL（文档 URL 与磁盘目录一一对应，
            // 缩略图里的同目录 js/css/图片相对引用才能解析）；相对路径无镜像语义，
            // 或 token 未就绪时，回退 raw 端点（锚定默认工作区根）。
            <iframe
              src={isAbsoluteFSPath(path) && serveToken ? filesApi.serveUrl(path, serveToken) : filesApi.rawUrl(path)}
              title={name}
              tabIndex={-1}
              loading="lazy"
              sandbox=""
              className="pointer-events-none origin-top-left border-0 bg-white"
              style={{
                width: HTML_THUMB_WIDTH,
                height: PREVIEW_H / HTML_THUMB_SCALE,
                transform: `scale(${HTML_THUMB_SCALE})`,
              }}
            />
          ) : kind === "text" ? (
            loading ? (
              <div className="flex flex-col gap-2 p-3">
                <div className="h-2 w-2/3 animate-pulse rounded bg-[var(--color-bg-hover)]" />
                <div className="h-2 w-full animate-pulse rounded bg-[var(--color-bg-hover)]" />
                <div className="h-2 w-5/6 animate-pulse rounded bg-[var(--color-bg-hover)]" />
              </div>
            ) : text ? (
              <TextPreview text={text} />
            ) : (
              <div className="flex size-full items-center justify-center text-11 text-[var(--color-text-tertiary)]">
                点击在工作台中查看内容
              </div>
            )
          ) : (
            <div className="flex size-full items-center justify-center text-11 text-[var(--color-text-tertiary)]">
              点击在工作台中打开
            </div>
          )}
        </div>
      </div>
    </Tooltip>
  );
}
