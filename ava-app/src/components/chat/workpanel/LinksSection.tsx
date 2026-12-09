// 访问链接列表：Agent 执行中访问过的 URL，点击在外部浏览器打开。
// 图标优先显示网站 favicon（icon.horse 服务，加载失败回退 Google，再回退 Globe）。
import { useState } from "react";
import { Globe, ExternalLink } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { WorkLink } from "../../../utils/sessionWorkExtractor";
import { Tooltip } from "../../common/Tooltip";

/** 在外部浏览器打开链接：Tauri 运行时用 plugin-opener，浏览器模式回退 window.open。 */
function openExternal(url: string) {
  if (typeof window !== "undefined" && (window as any).__TAURI_INTERNALS__) {
    void openUrl(url);
  } else {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

/** 提取 URL 的根域名，用于 favicon 查询。 */
function hostOf(url: string): string {
  try {
    const u = new URL(url);
    return u.hostname;
  } catch {
    return url.replace(/^https?:\/\//, "").split(/[/?#]/)[0];
  }
}

const FALLBACKS = [
  (host: string) => `https://icon.horse/icon/${encodeURIComponent(host)}`,
  (host: string) => `https://www.google.com/s2/favicons?domain=${encodeURIComponent(host)}&sz=32`,
];

function Favicon({ url }: { url: string }) {
  const host = hostOf(url);
  const [idx, setIdx] = useState(0);
  if (idx >= FALLBACKS.length) return <Globe size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />;
  return (
    <img
      src={FALLBACKS[idx](host)}
      alt=""
      loading="lazy"
      onError={() => setIdx((i) => i + 1)}
      className="h-3.5 w-3.5 shrink-0 rounded-xs object-contain"
    />
  );
}

export function LinksSection({ links }: { links: WorkLink[] }) {
  if (links.length === 0) {
    return (
      <div className="flex h-full min-h-[120px] flex-col items-center justify-center gap-2 text-center">
        <Globe size={22} className="text-[var(--color-text-quaternary)]" />
        <p className="text-12 text-[var(--color-text-tertiary)]">暂无访问链接</p>
      </div>
    );
  }

  return (
    <div className="space-y-0.5 p-2">
      {links.map((l, i) => (
        <Tooltip key={`${l.url}-${i}`} content={l.url} variant="multiline" side="top" wrapperClassName="block w-full">
          <button
            type="button"
            onClick={() => openExternal(l.url)}
            className="group flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <Favicon url={l.url} />
            <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-secondary)] group-hover:text-[var(--color-text-primary)]">
              {l.url.replace(/^https?:\/\//, "")}
            </span>
            {l.count > 1 && (
              <span className="shrink-0 rounded-full bg-[var(--color-bg-hover)] px-1.5 text-11 font-semibold text-[var(--color-text-tertiary)]">
                {l.count}
              </span>
            )}
            <ExternalLink size={12} className="shrink-0 text-[var(--color-text-quaternary)] opacity-0 transition-opacity group-hover:opacity-100" />
          </button>
        </Tooltip>
      ))}
    </div>
  );
}
