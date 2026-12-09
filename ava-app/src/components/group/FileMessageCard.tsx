// 群聊文件分享消息卡片（主流 IM 交互）：紧凑文件卡整体可点击预览
// （图片内联缩略图，媒体全屏查看器，文本弹窗），下载入口收进全屏查看器；
// 不可预览类型（归档/二进制）点击直接下载。消息内容格式（发送端 GroupChatView 生成）：
// `[文件] name (size)`。
import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { groupsApi } from "../../api/groups";
import { useGroupStore } from "../../store/groupStore";
import { useToastStore } from "../../store/toastStore";
import { MediaViewer } from "../common/MediaViewer";
import { Modal } from "../common/Modal";
import { fileIcon, mimeOf, previewKind } from "./filePreview";

/** 文件分享消息内容匹配：`[文件] name (size)`（size 由 formatSize 生成，形如 "52 B" / "1.2 MB"）。 */
export const FILE_MSG_REGEX = /^\[文件\] (.+) \(([\d.]+ [BKMGT]?B)\)$/;

interface FileMessageCardProps {
  groupId: string;
  name: string;
  mine: boolean;
}

/** 群文件消息卡：图标 + 文件名，整卡可点击预览（预览内提供下载）。 */
export function FileMessageCard({ groupId, name, mine }: FileMessageCardProps) {
  const downloadFile = useGroupStore((s) => s.downloadFile);
  const kind = previewKind(name);
  // 上传端点只存 basename 于 square `groups/<gid>/` 目录下。
  const path = `groups/${groupId}/${name}`;

  /** 图片内联缩略图 object URL（挂载即加载）。 */
  const [thumb, setThumb] = useState<string | null>(null);
  /** 全屏媒体查看器源（图片/视频/音频）。 */
  const [mediaSrc, setMediaSrc] = useState<string | null>(null);
  /** 文本预览内容与弹窗开关。 */
  const [textContent, setTextContent] = useState<string | null>(null);
  const [textOpen, setTextOpen] = useState(false);
  const [loading, setLoading] = useState(false);

  // 图片：挂载即拉取缩略图，聊天流内直接可见。
  useEffect(() => {
    if (kind !== "image") return;
    let cancelled = false;
    let url: string | null = null;
    groupsApi
      .fetchBlob(groupId, path)
      .then((blob) => {
        if (cancelled) return;
        url = URL.createObjectURL(new Blob([blob], { type: mimeOf(name) }));
        setThumb(url);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, [groupId, path, kind, name]);

  /** 点击卡片：文本弹窗 / 媒体全屏 / 不可预览类型直接下载。 */
  const openPreview = async () => {
    if (loading) return;
    if (!kind) {
      void downloadFile(groupId, path, name);
      return;
    }
    setLoading(true);
    try {
      const blob = await groupsApi.fetchBlob(groupId, path);
      if (kind === "text") {
        setTextContent(await blob.text());
        setTextOpen(true);
      } else {
        setMediaSrc(URL.createObjectURL(new Blob([blob], { type: mimeOf(name) })));
      }
    } catch (err) {
      useToastStore.getState().addToast("error", "预览失败", String(err));
    } finally {
      setLoading(false);
    }
  };

  const closeMedia = () => {
    // 缩略图 URL 由 effect 生命周期管理，这里只回收「查看」拉取的临时源。
    if (mediaSrc && mediaSrc !== thumb) URL.revokeObjectURL(mediaSrc);
    setMediaSrc(null);
  };

  return (
    <div
      onClick={() => void openPreview()}
      role="button"
      aria-label={`查看文件 ${name}`}
      className={`max-w-[320px] cursor-pointer rounded-md border px-3 py-2 transition-colors hover:brightness-95 ${
        mine
          ? "border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)]"
          : "border-[var(--color-border-default)] bg-[var(--color-bg-panel)] hover:bg-[var(--color-bg-hover)]"
      } theme-transition`}
    >
      <div className="flex items-center gap-2">
        {loading ? (
          <Loader2 size={18} className="shrink-0 animate-spin text-[var(--color-text-tertiary)]" />
        ) : (
          fileIcon(name)
        )}
        <div className="truncate text-13 font-medium text-[var(--color-text-primary)]">{name}</div>
      </div>

      {/* 图片内联缩略图（点击整卡全屏查看） */}
      {thumb && kind === "image" && (
        <img
          src={thumb}
          alt={name}
          onClick={(e) => {
            e.stopPropagation();
            setMediaSrc(thumb);
          }}
          className="mt-1.5 max-h-56 w-full cursor-zoom-in rounded-sm border border-[var(--color-border-subtle)] object-contain"
        />
      )}

      {/* 预览层（Portal 到 body，但 React 合成事件沿组件树冒泡回卡片 onClick，
          不阻断的话「关闭/蒙层」点击会被卡片重新拉起预览） */}
      <div onClick={(e) => e.stopPropagation()}>
        {/* 媒体全屏查看器（图片/视频/音频，内含下载） */}
        {mediaSrc && kind && kind !== "text" && (
          <MediaViewer
            src={mediaSrc}
            type={kind}
            fileName={name}
            onClose={closeMedia}
            onDownload={() => void downloadFile(groupId, path, name)}
          />
        )}

        {/* 文本预览弹窗 */}
        <Modal isOpen={textOpen} onClose={() => setTextOpen(false)} title={name} size="full" hideFooter>
          <pre className="max-h-[70vh] overflow-auto custom-scrollbar whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-[var(--color-text-primary)]">
            {textContent}
          </pre>
        </Modal>
      </div>
    </div>
  );
}
