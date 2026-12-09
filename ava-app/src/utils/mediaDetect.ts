// 工具结果的媒体识别工具。
// 从工具结果正文中识别可内联预览的媒体，供聊天流中的 ToolDetail 结构化渲染使用。
// 统一 ToolResult 规范（见 docs/design/tool-result-spec.md）：媒体工具在结果中直接
// 产出标准内容块，此处只按标准结构识别，不做启发式猜测：
// - data:image/...;base64,... 字符串（data URL）；
// - { type: "image", source: { type: "base64", media_type, data } } 标准图片块；
// - 截图/生成类工具返回的本地路径或远程 URL 字段。
// 另兼容历史会话中被双重序列化的结果正文（确定性解包到对象，非猜测）。

export interface MediaPreviewData {
  kind: "image" | "video" | "audio";
  /** 可加载的展示 URL（data / http / 本地路径，本地路径由组件经 /v1/files/base64 解析） */
  url: string;
  /** 是否本地文件路径（需走 /v1/files/base64 读取） */
  local: boolean;
  /** 展示标题（如截图/生成提示词） */
  title?: string;
  /** TTS 缓存产物（data_dir 下，工作区外）：经 /v1/tts/audio 读取而非 files 端点 */
  tts?: boolean;
}

/**
 * 尝试把字符串解析为 JSON 对象（失败返回 null）。
 * 历史会话中的超限工具结果曾被双重序列化（外层多包一层 JSON 字符串字面量，
 * 形如 "{\"ok\":true,...}"），先整体解析并逐层解包到对象为止；
 * 失败再回退到宽松解析（容忍结果前的非 JSON 前缀文本）。
 */
function parseJsonObject(text: string): Record<string, unknown> | null {
  if (!text) return null;
  try {
    let parsed: unknown = JSON.parse(text);
    for (let i = 0; i < 2 && typeof parsed === "string"; i++) {
      parsed = JSON.parse(parsed);
    }
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // 回退到宽松解析。
  }
  const start = text.indexOf("{");
  if (start < 0) return null;
  try {
    const parsed = JSON.parse(text.slice(start));
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

/** 判断是否远程/内联 URL。 */
function isRemote(value: string): boolean {
  return /^(https?:\/\/|data:|blob:|asset:|file:)/i.test(value.trim());
}

/** 依据扩展名推断媒体类别。 */
function kindFromPath(path: string): "image" | "video" | "audio" | null {
  const ext = path.split(/[\\/]/).pop()?.split("?")[0].split(".").pop()?.toLowerCase() || "";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico"].includes(ext)) return "image";
  if (["mp4", "webm", "mov", "avi", "mkv"].includes(ext)) return "video";
  if (["mp3", "wav", "ogg", "flac", "m4a", "aac"].includes(ext)) return "audio";
  return null;
}

/** 从工具结果中识别媒体。无法识别返回 null。 */
export function detectMedia(content: string): MediaPreviewData | null {
  if (!content) return null;
  const trimmed = content.trim();

  // 1. 直接为 data 图片 URL（如浏览器截图回填的 base64）。
  if (/^data:image\/[a-z+.-]+;base64,/i.test(trimmed)) {
    return { kind: "image", url: trimmed, local: false, title: "截图" };
  }

  // 2. 纯远程图片 URL。
  if (/^https?:\/\/.+\.(png|jpe?g|gif|webp|svg|bmp)(\?.*)?$/i.test(trimmed)) {
    return { kind: "image", url: trimmed, local: false, title: "图片" };
  }

  // 3. JSON 结构化字段。
  const data = parseJsonObject(trimmed);
  if (data) {
    // 3a. 标准图片块 { type: "image", source: { type: "base64", media_type, data } }
    // （统一 ToolResult 规范：computer / BrowserControlScreenshot 等媒体工具直接产出）。
    const source = data.source;
    if (data.type === "image" && source && typeof source === "object") {
      const s = source as Record<string, unknown>;
      if (s.type === "base64" && typeof s.data === "string" && s.data) {
        const mediaType = typeof s.media_type === "string" ? s.media_type : "image/png";
        const url = `data:${mediaType};base64,${s.data}`;
        return { kind: "image", url, local: false, title: "截图" };
      }
    }

    // 3b. speak 工具结果签名：{path: "*.wav", sample_rate, duration_sec, bytes, cached}
    // （TTS 产物在 data_dir 下、工作区外，由 InlineMediaPreview 经 /v1/tts/audio 读取）。
    if (
      typeof data.path === "string" &&
      data.path.toLowerCase().endsWith(".wav") &&
      typeof data.sample_rate === "number"
    ) {
      return { kind: "audio", url: data.path, local: true, title: "语音合成", tts: true };
    }

    // 3c. 截图/生成结果字段：screenshot_url / image_path / video_path / audio_path / result_url / local_path
    const pathFields = ["screenshot_url", "image_path", "video_path", "audio_path", "result_url", "local_path"];
    for (const field of pathFields) {
      const v = data[field];
      if (typeof v === "string" && v.trim()) {
        const kind = field.includes("video") ? "video" : field.includes("audio") ? "audio" : kindFromPath(v);
        if (kind) {
          return { kind, url: v.trim(), local: !isRemote(v), title: kind === "image" ? "图片" : kind === "video" ? "视频" : "音频" };
        }
      }
    }
  }

  return null;
}
