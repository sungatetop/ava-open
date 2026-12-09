import React, { useState, useEffect } from "react";
import {
  ChevronLeft,
  ChevronRight,
  RotateCw,
  Shield,
  ExternalLink,
  Lock,
  MousePointer2,
  Plus,
} from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { invoke } from "@tauri-apps/api/core";
import type { BrowserTab as BrowserTabType } from "../../store/browserStore";
import { useBrowserElementStore } from "../../store/browserElementStore";
import { Tooltip } from "../common/Tooltip";

interface BrowserToolbarProps {
  tab?: BrowserTabType;
}

/** 浏览器工具栏：地址栏、后退/前进/刷新、HTTPS 锁、元素拾取、外部打开、新建标签。 */
export function BrowserToolbar({ tab }: BrowserToolbarProps) {
  const [urlInput, setUrlInput] = useState(tab?.url || "");
  const isPickerMode = useBrowserElementStore((state) => state.isPickerMode);
  const setPickerMode = useBrowserElementStore((state) => state.setPickerMode);

  useEffect(() => {
    if (tab?.url) setUrlInput(tab.url);
  }, [tab?.url]);

  if (!tab) return null;

  const handleTogglePicker = () => {
    const next = !isPickerMode;
    setPickerMode(next);
    void invoke("set_browser_element_picker", { tabId: tab.id, enabled: next }).catch((e) =>
      console.warn("[picker] toggle failed:", e)
    );
  };

  const handleNavigate = (e: React.FormEvent) => {
    e.preventDefault();
    let finalUrl = urlInput.trim();
    if (!finalUrl) return;
    if (!/^https?:\/\//i.test(finalUrl)) finalUrl = `https://${finalUrl}`;
    void invoke("open_browser_tab", { url: finalUrl }).catch(() => {});
  };

  const goBack = () => void invoke("go_back_browser_tab", { tabId: tab.id }).catch(() => {});
  const goForward = () => void invoke("go_forward_browser_tab", { tabId: tab.id }).catch(() => {});
  const handleRefresh = () => void invoke("reload_browser_tab", { tabId: tab.id }).catch(() => {});
  const handleNewTab = () => void invoke("open_browser_tab", { url: "https://www.bing.com" }).catch(() => {});

  const isHttps = tab?.url?.startsWith("https://");

  return (
    <div className="h-9 bg-[var(--color-bg-hover)] flex items-center px-2 space-x-2 border-b border-[var(--color-border-default)] shrink-0">
      <div className="flex space-x-1">
        <Tooltip content="后退" side="top">
          <button
            onClick={goBack}
            aria-label="后退"
            className="p-1 hover:bg-[var(--color-bg-hover)] rounded-md text-[var(--text-muted)] disabled:opacity-30 transition-colors"
          >
            <ChevronLeft size={15} />
          </button>
        </Tooltip>
        <Tooltip content="前进" side="top">
          <button
            onClick={goForward}
            aria-label="前进"
            className="p-1 hover:bg-[var(--color-bg-hover)] rounded-md text-[var(--text-muted)] disabled:opacity-30 transition-colors"
          >
            <ChevronRight size={15} />
          </button>
        </Tooltip>
        <Tooltip content={tab.isLoading ? "正在加载..." : "刷新页面"} side="top">
          <button
            onClick={handleRefresh}
            aria-label="刷新页面"
            className={`p-1 hover:bg-[var(--color-bg-hover)] rounded-md text-[var(--text-muted)] transition-colors ${tab.isLoading ? "animate-spin text-primary" : ""}`}
            disabled={tab.isLoading}
          >
            <RotateCw size={13} />
          </button>
        </Tooltip>
      </div>

      <form
        onSubmit={handleNavigate}
        className="flex-1 bg-[var(--color-bg-hover)] rounded-full px-3 py-1 flex items-center space-x-2 border border-[var(--color-border-subtle)] focus-within:border-[var(--color-border-focus)] focus-within:bg-[var(--color-bg-active)] transition-all"
      >
        {isHttps ? (
          <Lock size={10} className="text-[var(--color-success)] shrink-0" />
        ) : (
          <Shield size={10} className="text-[var(--color-warning)] shrink-0" />
        )}
        <input
          type="text"
          value={urlInput}
          onChange={(e) => setUrlInput(e.target.value)}
          className="bg-transparent border-none outline-none flex-1 text-11 text-[var(--text-main)] placeholder:text-[var(--text-muted)] font-medium"
          placeholder="输入地址并回车访问..."
        />
      </form>

      <div className="flex items-center space-x-1">
        <Tooltip content="新建标签页" side="top">
          <button
            onClick={handleNewTab}
            aria-label="新建标签页"
            className="p-1 hover:bg-[var(--color-bg-hover)] rounded-md text-[var(--text-muted)] transition-colors"
          >
            <Plus size={15} />
          </button>
        </Tooltip>
        <Tooltip
          content={isPickerMode ? "退出拾取模式" : "开启拾取模式，选择页面元素"}
          side="top"
        >
          <button
            onClick={handleTogglePicker}
            aria-label={isPickerMode ? "退出拾取模式" : "开启拾取模式，选择页面元素"}
            className={`p-1 rounded-md transition-colors ${
              isPickerMode
                ? "bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)]"
                : "hover:bg-[var(--color-bg-hover)] text-[var(--text-muted)]"
            }`}
          >
            <MousePointer2 size={13} />
          </button>
        </Tooltip>
        <Tooltip content="在外部浏览器打开" side="top">
          <button
            onClick={() => tab && void openUrl(tab.url)}
            aria-label="在外部浏览器打开"
            className="p-1 hover:bg-[var(--color-bg-hover)] rounded-md text-[var(--text-muted)] transition-colors"
          >
            <ExternalLink size={15} />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
