/**
 * 管家对话的附件气泡：文件卡片 / 图片预览 / 视频播放器。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import { useState } from "react";
import { Tooltip } from "../common/Tooltip";
import { getAssetUrl } from "../../utils/asset";
import { fileNameOf, openLocalFile, revealLocalFile } from "./butlerConversationShared";

/**
 * 文件消息卡片（微信式：扩展名徽标 + 文件名，点击用系统默认程序打开；悬浮
 * 出现「所在文件夹」定位）。管线传 `onOpen` 时改走 Canvas 工作台打开。
 */
export function FileBubble({ path, onOpen }: { path: string; onOpen?: () => void }) {
  const name = fileNameOf(path);
  const ext = name.includes(".") ? name.split(".").pop()!.toUpperCase().slice(0, 4) : "FILE";
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={() => (onOpen ? onOpen() : void openLocalFile(path))}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          if (onOpen) onOpen();
          else void openLocalFile(path);
        }
      }}
      className="group flex w-[220px] cursor-pointer items-center gap-2.5 rounded-sm bg-[var(--butler-bubble-other-bg)] px-3 py-2.5 text-[var(--butler-bubble-other-text)] shadow-[var(--butler-bubble-shadow)] transition-[filter] hover:brightness-[0.97]"
    >
      <span className="flex size-9 shrink-0 items-center justify-center rounded-xs bg-[var(--color-bg-hover)] text-10 font-semibold text-[var(--color-text-secondary)]">
        {ext}
      </span>
      <Tooltip content={path} variant="multiline" side="top" wrapperClassName="min-w-0 flex-1">
        <span className="block truncate text-12">{name}</span>
      </Tooltip>
      <Tooltip content="显示所在文件夹" side="top">
        <button
          type="button"
          className="shrink-0 text-10 text-[var(--color-text-tertiary)] opacity-0 transition-opacity hover:text-[var(--color-accent)] group-hover:opacity-100"
          onClick={(e) => {
            e.stopPropagation();
            void revealLocalFile(path);
          }}
        >
          所在文件夹
        </button>
      </Tooltip>
    </div>
  );
}

/** 图片消息气泡（微信式直出预览；`onOpen` 传则点击在 Canvas 工作台打开，否则用系统看图）。 */
export function ImageBubble({ path, onOpen }: { path: string; onOpen?: () => void }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <FileBubble path={path} onOpen={onOpen} />;
  return (
    <img
      src={getAssetUrl(path)}
      alt={fileNameOf(path)}
      className="max-h-[180px] max-w-[230px] cursor-pointer rounded-lg object-cover"
      onError={() => setFailed(true)}
      onClick={() => (onOpen ? onOpen() : void openLocalFile(path))}
    />
  );
}

/** 视频消息气泡（内联播放器；加载失败回退文件卡片）。 */
export function VideoBubble({ path }: { path: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <FileBubble path={path} />;
  return (
    <video
      src={getAssetUrl(path)}
      controls
      preload="metadata"
      className="max-w-[230px] rounded-lg"
      onError={() => setFailed(true)}
    />
  );
}
