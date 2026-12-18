// 编排画布节点的媒体/文件预览子件（纯移动自 FlowNode.tsx，逻辑不变）。
// 覆盖：创作产物内联预览（图/视频/音频）与文件节点图片缩略图（可上传更换）。

import { useEffect, useRef, useState } from "react";
import { filesApi } from "../../../api/files";
import { MediaViewer } from "../../common/MediaViewer";
import { Tooltip } from "../../common/Tooltip";
import { mediaMime, type MediaKind } from "./nodeMedia";

/** 创作产物内联预览：本地路径经 /v1/files/base64 转 data URL；供应商 URL 直用。
 *  图片点击经 MediaViewer 全屏查看。 */
export function CreativeMediaPreview({ src, kind }: { src: string; kind: MediaKind }) {
  const [mediaSrc, setMediaSrc] = useState("");
  const [zoomed, setZoomed] = useState(false);

  useEffect(() => {
    if (/^https?:/i.test(src)) {
      setMediaSrc(src);
      return;
    }
    let cancelled = false;
    filesApi
      .readBase64(src)
      .then((res) => !cancelled && setMediaSrc(`data:${mediaMime(src)};base64,${res.base64}`))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [src]);

  if (!mediaSrc) {
    return (
      <div className="mt-2 rounded-md bg-[var(--color-bg-hover)] px-2 py-3 text-11 text-[var(--color-text-tertiary)]">
        产物加载中…
      </div>
    );
  }
  if (kind === "image") {
    return (
      <div className="mt-2">
        <img
          src={mediaSrc}
          alt="生成图片"
          className="max-h-48 w-full cursor-zoom-in rounded-md border border-[var(--color-border-subtle)] object-contain"
          onClick={() => setZoomed(true)}
        />
        {zoomed && <MediaViewer src={mediaSrc} type="image" fileName={src} onClose={() => setZoomed(false)} />}
      </div>
    );
  }
  if (kind === "video") {
    return (
      <video
        src={mediaSrc}
        controls
        className="mt-2 max-h-48 w-full rounded-md border border-[var(--color-border-subtle)]"
      />
    );
  }
  return <audio src={mediaSrc} controls className="mt-2 w-full" />;
}

/** 文件/图片节点预览：配置路径为图片时内联缩略图（点击放大）；悬浮「更换」
 *  经 /v1/uploads 上传本地图片并回填 file_path（可切换图片）。 */
export function FileImagePreview({
  path,
  disabled,
  onChange,
}: {
  path: string;
  disabled: boolean;
  onChange: (patch: Record<string, unknown>) => void;
}) {
  const [mediaSrc, setMediaSrc] = useState("");
  const [zoomed, setZoomed] = useState(false);
  const [uploading, setUploading] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (/^https?:/i.test(path)) {
      setMediaSrc(path);
      return;
    }
    let cancelled = false;
    filesApi
      .readBase64(path)
      .then((res) => !cancelled && setMediaSrc(`data:${mediaMime(path)};base64,${res.base64}`))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [path]);

  const handlePick = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = ""; // 允许重复选择同一文件
    if (!file) return;
    setUploading(true);
    filesApi
      .upload(file, file.name, file.type || "application/octet-stream")
      .then((resp) => onChange({ file_path: resp.path }))
      .catch(() => {})
      .finally(() => setUploading(false));
  };

  return (
    <div className="group/preview relative mt-2 nodrag" onClick={(e) => e.stopPropagation()}>
      {mediaSrc ? (
        <img
          src={mediaSrc}
          alt="节点图片"
          className="max-h-40 w-full cursor-zoom-in rounded-md border border-[var(--color-border-subtle)] object-contain"
          onClick={() => setZoomed(true)}
        />
      ) : (
        <div className="rounded-md bg-[var(--color-bg-hover)] px-2 py-3 text-11 text-[var(--color-text-tertiary)]">
          图片加载中…
        </div>
      )}
      {!disabled && (
        <Tooltip content="更换图片（上传本地图并替换节点文件）" wrapperClassName="inline-flex absolute right-1.5 top-1.5">
          <button
            onClick={() => fileRef.current?.click()}
            className="hidden rounded bg-[var(--color-bg-scrim-strong)] px-1.5 py-0.5 text-11 font-semibold text-white group-hover/preview:block hover:bg-[var(--overlay-backdrop-strong)]"
          >
            {uploading ? "上传中…" : "更换"}
          </button>
        </Tooltip>
      )}
      <input ref={fileRef} type="file" accept="image/*" className="hidden" onChange={handlePick} />
      {zoomed && <MediaViewer src={mediaSrc} type="image" fileName={path} onClose={() => setZoomed(false)} />}
    </div>
  );
}
