import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { filesApi } from "../../../api/files";
import { getAssetUrl } from "../../../utils/asset";
import type { Attachment } from "../../../types/chat";

/** 待上传附件：web/图片携带内容 Blob；Tauri 文档类仅携带本地路径（服务端复制）。 */
type PickedFile = { name: string; mime: string } & ({ blob: Blob } | { srcPath: string });

/** 依据文件扩展名推断 MIME 类型（用于附件类别判定与预览）。 */
function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", flac: "audio/flac", aac: "audio/aac",
    pdf: "application/pdf", txt: "text/plain", md: "text/markdown",
    json: "application/json", csv: "text/csv",
  };
  return map[ext] || "application/octet-stream";
}

/**
 * 附件选择/上传/拖拽链路：web 与 Tauri 统一经 /v1/uploads 落盘，返回服务端路径随消息发送；
 * 预览用本地 objectURL（会话内有效，重载后走 transcript 中的 data URL）。
 * Tauri 文档类（非图片）不读取/转发文件内容，仅告知服务端本地路径，
 * 由服务端复制进上传缓存目录（避免大文档经 webview 二进制转发）。
 */
export function useMessageAttachments({
  attachments,
  onAttachmentsChange,
}: {
  attachments?: Attachment[];
  onAttachmentsChange?: (attachments: Attachment[]) => void;
}) {
  const handlePickAttachments = async () => {
    try {
      const isTauri = typeof window !== "undefined" && window.__TAURI_INTERNALS__ !== undefined;
      const files: PickedFile[] = [];
      if (isTauri) {
        const selected = await open({
          multiple: true,
          title: "选择附件",
          filters: [
            { name: "图片", extensions: ["png", "jpg", "jpeg", "gif", "webp", "svg"] },
            { name: "视频", extensions: ["mp4", "webm", "ogv"] },
            { name: "音频", extensions: ["mp3", "wav", "oga", "flac", "aac"] },
            { name: "所有文件", extensions: ["*"] },
          ],
        });
        if (!selected) return;
        const paths = Array.isArray(selected) ? selected : [selected];
        for (const p of paths) {
          const name = p.split(/[\\/]/).pop() || p;
          if (/\.(png|jpe?g|gif|webp|svg|bmp|ico)$/i.test(name)) {
            // 图片：读回内容走二进制上传（内联多模态与预览需要）。
            const res = await fetch(getAssetUrl(p));
            if (!res.ok) throw new Error(`读取文件失败: ${p}`);
            const blob = await res.blob();
            files.push({ blob, name, mime: blob.type || mimeFromName(p) });
          } else {
            // 文档类：只传本地路径，服务端自行复制存储。
            files.push({ srcPath: p, name, mime: mimeFromName(p) });
          }
        }
      } else {
        const picked = await new Promise<File[]>((resolve) => {
          const input = document.createElement("input");
          input.type = "file";
          input.multiple = true;
          input.onchange = () => resolve(Array.from(input.files ?? []));
          input.click();
        });
        for (const f of picked) {
          files.push({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) });
        }
      }
      await uploadAsAttachments(files);
    } catch (err) {
      console.error("[input] 选择附件失败:", err);
    }
  };

  // 统一上传：文件经 /v1/uploads 落盘为附件（附件选择器与图片粘贴共用）。
  const uploadAsAttachments = async (files: PickedFile[]) => {
    const items: Attachment[] = [];
    for (const f of files) {
      const resp =
        "srcPath" in f
          ? await filesApi.uploadFromPath(f.srcPath, f.name, f.mime)
          : await filesApi.upload(f.blob, f.name, f.mime);
      items.push({
        id: `att-${Date.now()}-${items.length}`,
        name: resp.name,
        path: resp.path,
        type: resp.mime_type,
        url: "blob" in f ? URL.createObjectURL(f.blob) : "",
        size: resp.size,
      });
    }
    onAttachmentsChange?.([...(attachments || []), ...items]);
  };

  // 粘贴图片上传：截图 / 复制的图片直接 Ctrl+V 即附加（编辑器检出剪贴板文件后回调）。
  const handlePasteFiles = (files: File[]) => {
    void uploadAsAttachments(files.map((f) => ({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) })))
      .catch((err) => console.error("[input] 粘贴图片上传失败:", err));
  };

  // 拖入文件上传：文件拖到输入框即附加（与选择/粘贴共用上传链路）。
  // 仅对携带文件的拖拽生效（types 含 "Files"），不干扰内部节点拖拽（如 FlowCanvas）。
  const [dragOver, setDragOver] = useState(false);
  const handleDragOver = (e: React.DragEvent) => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    setDragOver(true);
  };
  const handleDragLeave = (e: React.DragEvent) => {
    // dragleave 在移入/移出子元素时也会触发，仅在真正离开 omnibox 时复位高亮。
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    setDragOver(false);
  };
  const handleDrop = (e: React.DragEvent) => {
    e.preventDefault();
    setDragOver(false);
    const files = Array.from(e.dataTransfer.files);
    if (files.length === 0) return;
    void uploadAsAttachments(files.map((f) => ({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) })))
      .catch((err) => console.error("[input] 拖入文件上传失败:", err));
  };

  const removeAttachment = (id: string) => {
    onAttachmentsChange?.((attachments || []).filter((a) => a.id !== id));
  };

  return { handlePickAttachments, handlePasteFiles, dragOver, handleDragOver, handleDragLeave, handleDrop, removeAttachment };
}
