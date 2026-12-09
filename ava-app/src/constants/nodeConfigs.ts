/**
 * 创作画布节点配置常量
 *
 * 包含各节点类型的配置选项常量，供节点组件复用。
 */

export const IMAGE_SIZES = [
  { id: "1:1", label: "1:1 方形" },
  { id: "4:3", label: "4:3" },
  { id: "16:9", label: "16:9" },
  { id: "9:16", label: "9:16" },
  { id: "3:4", label: "3:4" },
] as const;

export const VIDEO_SIZES = [
  { id: "720P", label: "720P" },
  { id: "1080P", label: "1080P" },
  { id: "16:9", label: "16:9" },
  { id: "9:16", label: "9:16" },
  { id: "1:1", label: "1:1" },
] as const;

export const DEFAULT_IMAGE_SIZE = "1:1";
export const DEFAULT_VIDEO_SIZE = "720P";
export const DEFAULT_DURATION = 5;
export const DEFAULT_ASPECT_RATIO = "1:1";

/** 文本处理操作 */
export const TEXT_OPERATIONS = [
  { id: "summarize", label: "摘要提取", desc: "提取文本核心要点，生成简洁摘要", icon: "FileText" },
  { id: "translate", label: "翻译", desc: "将文本翻译为指定语言", icon: "Languages" },
  { id: "rewrite", label: "重写", desc: "以不同表达方式重写文本", icon: "RefreshCw" },
  { id: "expand", label: "扩写", desc: "在保留原意基础上扩展丰富内容", icon: "Expand" },
  { id: "compress", label: "压缩", desc: "精简文本，去除冗余信息", icon: "Minimize" },
  { id: "format", label: "格式化", desc: "规范文本的排版与格式", icon: "AlignLeft" },
] as const;

/** 输出格式 */
export const OUTPUT_FORMATS = [
  { id: "auto", label: "自动", desc: "根据内容自动选择格式" },
  { id: "png", label: "PNG", desc: "PNG 图片格式" },
  { id: "jpg", label: "JPG", desc: "JPG 图片格式" },
  { id: "webp", label: "WEBP", desc: "WebP 图片格式" },
  { id: "mp4", label: "MP4", desc: "MP4 视频格式" },
  { id: "gif", label: "GIF", desc: "GIF 动图格式" },
  { id: "txt", label: "TXT", desc: "纯文本格式" },
  { id: "md", label: "MD", desc: "Markdown 格式" },
  { id: "json", label: "JSON", desc: "JSON 数据格式" },
] as const;

/** 图像增强操作 */
export const IMAGE_ENHANCEMENTS = [
  { id: "none", label: "无", desc: "不进行增强" },
  { id: "upscale", label: "超分辨率", desc: "提升图像分辨率" },
  { id: "denoise", label: "降噪", desc: "去除图像噪点" },
  { id: "sharpen", label: "锐化", desc: "增强图像边缘清晰度" },
  { id: "colorize", label: "着色", desc: "为图像着色" },
] as const;

/** 视频质量选项 */
export const VIDEO_QUALITIES = [
  { id: "480p", label: "480P", resolution: "854×480", desc: "标清" },
  { id: "720p", label: "720P", resolution: "1280×720", desc: "高清" },
  { id: "1080p", label: "1080P", resolution: "1920×1080", desc: "全高清" },
  { id: "4k", label: "4K", resolution: "3840×2160", desc: "超高清" },
] as const;
