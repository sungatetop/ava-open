import React from "react";
import type { BrowserTab as BrowserTabType } from "../../store/browserStore";

interface BrowserTabProps {
  tab: BrowserTabType;
  containerRef: React.RefObject<HTMLDivElement | null>;
}

/** 浏览器标签页占位：作为 Native Webview 的坐标参考（webview 覆盖其上）。 */
export function BrowserTab({ tab, containerRef }: BrowserTabProps) {
  return (
    <div
      ref={containerRef}
      className="w-full h-full relative bg-transparent overflow-hidden"
      data-tab-id={tab.id}
    />
  );
}
