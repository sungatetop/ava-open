import { useRef, useState } from "react";
import { ImagePlus, RefreshCw, Upload } from "lucide-react";
import { agentsApi } from "../../api/agents";
import {
  AVATAR_GENDERS,
  AVATAR_LIBRARY,
  libraryAvatarPath,
  type AvatarGender,
} from "../../utils/avatarLibrary";
import { AgentAvatar, avatarUrl } from "./AgentAvatar";
import { Tooltip } from "../common/Tooltip";

/** 图片压缩：居中裁剪正方形 → 缩放到 target² → WebP 0.85（不支持时降级 JPEG）。
 *  供智能体与用户资料（UserSettings）头像上传共用。 */
export async function compressToSquare(file: File, target: number): Promise<{ blob: Blob; ext: "webp" | "jpeg" }> {
  const url = URL.createObjectURL(file);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("图片读取失败"));
      el.src = url;
    });
    const canvas = document.createElement("canvas");
    canvas.width = target;
    canvas.height = target;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("Canvas 不可用");
    ctx.imageSmoothingQuality = "high";
    const side = Math.min(img.width, img.height);
    ctx.drawImage(img, (img.width - side) / 2, (img.height - side) / 2, side, side, 0, 0, target, target);
    const webp = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/webp", 0.85));
    if (webp) return { blob: webp, ext: "webp" };
    const jpeg = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.85));
    if (!jpeg) throw new Error("图片压缩失败");
    return { blob: jpeg, ext: "jpeg" };
  } finally {
    URL.revokeObjectURL(url);
  }
}

/** 头像选择器：预置头像库（领域 × 男女）+ 本地图片上传（压缩 512²）+ 清除。
 *  value 为 AgentDef.avatar 原始值：预置 = 相对文件名，上传 = /v1/agents/avatars/ URL，null = 未设置。 */
export function AvatarPicker({
  value,
  onChange,
  name,
}: {
  value?: string | null;
  onChange: (avatar: string | null) => void;
  name: string;
}) {
  const [libraryOpen, setLibraryOpen] = useState(false);
  const [gender, setGender] = useState<AvatarGender>("female");
  const [uploading, setUploading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  const handleFile = async (file: File) => {
    setError(null);
    setUploading(true);
    try {
      const { blob, ext } = await compressToSquare(file, 512);
      const res = await agentsApi.uploadAvatar(blob, ext);
      onChange(res.url);
      setLibraryOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "头像上传失败");
    } finally {
      setUploading(false);
    }
  };

  return (
    <div>
      <div className="flex items-center gap-3">
        <AgentAvatar src={avatarUrl(value)} name={name || "智能体"} />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => setLibraryOpen((o) => !o)}
            >
              <ImagePlus size={13} />
              预设头像
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={uploading}
              onClick={() => fileRef.current?.click()}
            >
              <Upload size={13} />
              {uploading ? "上传中…" : "上传自定义"}
            </button>
            {value && (
              <Tooltip content="清除头像，恢复名称首字占位" variant="multiline" side="top">
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  onClick={() => onChange(null)}
                >
                  <RefreshCw size={13} />
                  清除
                </button>
              </Tooltip>
            )}
          </div>
          <p className="mt-1 text-11 text-[var(--color-text-quaternary)]">
            {error
              ? error
              : value
                ? value.startsWith("/v1/")
                  ? "已上传自定义头像"
                  : "已选择预置头像"
                : "未设置 · 显示名称首字"}
          </p>
        </div>
      </div>

      <input
        ref={fileRef}
        type="file"
        accept="image/png,image/jpeg,image/webp"
        className="hidden"
        onChange={(e) => {
          const f = e.target.files?.[0];
          e.target.value = ""; // 允许重复选择同一文件
          if (f) void handleFile(f);
        }}
      />

      {libraryOpen && (
        <div className="mt-3 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] p-3">
          <div className="mb-2 flex items-center gap-1">
            {AVATAR_GENDERS.map((g) => (
              <button
                key={g.value}
                type="button"
                onClick={() => setGender(g.value)}
                className={`rounded-xs px-2 py-0.5 text-11 transition-colors ${
                  gender === g.value
                    ? "bg-[var(--color-accent-subtle)] font-[var(--weight-semibold)] text-[var(--color-accent)]"
                    : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)]"
                }`}
              >
                {g.label}
              </button>
            ))}
            <span className="ml-auto text-11 text-[var(--color-text-quaternary)]">按领域选择</span>
          </div>
          <div className="grid grid-cols-6 gap-1.5">
            {AVATAR_LIBRARY.map((item) => {
              const path = libraryAvatarPath(item.id, gender);
              const selected = value === path;
              return (
                <Tooltip key={item.id} content={item.name} side="top">
                  <button
                    type="button"
                    onClick={() => onChange(path)}
                    className={`flex flex-col items-center gap-0.5 rounded-sm p-1 transition-colors hover:bg-[var(--color-bg-hover)] ${
                      selected ? "bg-[var(--color-accent-subtle)]" : ""
                    }`}
                  >
                    <img
                      src={`/avatars/${path}`}
                      alt={item.name}
                      className="h-9 w-9 rounded-xs object-cover"
                    />
                    <span className="w-full truncate text-center text-11 text-[var(--color-text-tertiary)]">
                      {item.name}
                    </span>
                  </button>
                </Tooltip>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
