// 编排画布节点的媒体嗅探工具（纯移动自 FlowNode.tsx，逻辑不变）。
// 纯函数/类型文件，与 nodeMediaPreview.tsx（组件）分离：组件文件混合导出函数会触发 react-refresh 告警。

/** 生成产物常见扩展名 → MIME（仅覆盖创作供应商典型输出）。 */
export function mediaMime(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime",
    mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", flac: "audio/flac", aac: "audio/aac",
  };
  return map[ext] || "application/octet-stream";
}

export type MediaKind = "image" | "video" | "audio";

/** 检测创作生成家族产物键（后端 generation_output 键名契约：`<kind>_path` 主 /
 *  `<kind>_url` 旁路），返回内联预览类别与取值。 */
export function detectMedia(result: Record<string, unknown>): { kind: MediaKind; src: string } | null {
  for (const kind of ["image", "video", "audio"] as const) {
    const v = result[`${kind}_path`] ?? result[`${kind}_url`];
    if (typeof v === "string" && v.trim()) return { kind, src: v };
  }
  return null;
}

/** 图片扩展名嗅探（文件/图片节点预览判定）。 */
const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "bmp"]);

export function isImagePath(path: string): boolean {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  return IMAGE_EXTS.has(ext);
}
