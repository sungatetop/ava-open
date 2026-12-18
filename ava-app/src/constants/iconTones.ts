// 图标彩色化助手 —— 「语义色调 + 分类图标」的单一事实来源。
//
// 设计原则（飞书式克制多彩）：
// - 图标着色、文字保持中性，饱和度受 token 约束（≤70%）；
// - 仅用于图标与小面积徽标底色，禁止大面积背景或正文着色；
// - tone token 定义见 assets/style/design-tokens.css 的 `--tone-*`（亮/暗各一份）。
import {
  Bot,
  Camera,
  File,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileJson,
  FileSpreadsheet,
  FileText,
  FileVideo,
  Globe,
  Image as ImageIcon,
  ListTodo,
  MessageCircleQuestion,
  Monitor,
  Puzzle,
  Search,
  Sparkles,
  SquareTerminal,
  Workflow,
  Wrench,
  Zap,
  type LucideIcon,
} from "lucide-react";
import {
  COMFY_TOOLS,
  CREATIVE_TOOLS,
  FILE_TOOLS,
  NAVIGATION_TOOLS,
  SCREENSHOT_TOOLS,
  SHELL_TOOLS,
  SUBAGENT_TOOLS,
  parseMcpToolName,
} from "./toolNames";

/** 7 个语义色调 + 中性兜底（对应 design-tokens.css 的 --tone-* token）。 */
export type IconTone =
  | "blue"
  | "green"
  | "amber"
  | "cyan"
  | "violet"
  | "orange"
  | "rose"
  | "neutral";

/**
 * tone → Tailwind 类：`icon` 图标着色、`chip` 小面积底色徽标、`dot` 实心圆点、
 * `border` 描边。全字面量静态映射 —— Tailwind JIT 只扫描源码文本，动态拼接的
 * 模板串（如 `bg-[var(--tone-${tone})]`）不会生成对应工具类，必须逐 tone 写全。
 */
const TONE_CLASSES: Record<
  IconTone,
  { icon: string; chip: string; dot: string; border: string }
> = {
  blue: {
    icon: "text-[var(--tone-blue)]",
    chip: "bg-[var(--tone-blue-subtle)] text-[var(--tone-blue)]",
    dot: "bg-[var(--tone-blue)]",
    border: "border-[var(--tone-blue)]",
  },
  green: {
    icon: "text-[var(--tone-green)]",
    chip: "bg-[var(--tone-green-subtle)] text-[var(--tone-green)]",
    dot: "bg-[var(--tone-green)]",
    border: "border-[var(--tone-green)]",
  },
  amber: {
    icon: "text-[var(--tone-amber)]",
    chip: "bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)]",
    dot: "bg-[var(--tone-amber)]",
    border: "border-[var(--tone-amber)]",
  },
  cyan: {
    icon: "text-[var(--tone-cyan)]",
    chip: "bg-[var(--tone-cyan-subtle)] text-[var(--tone-cyan)]",
    dot: "bg-[var(--tone-cyan)]",
    border: "border-[var(--tone-cyan)]",
  },
  violet: {
    icon: "text-[var(--tone-violet)]",
    chip: "bg-[var(--tone-violet-subtle)] text-[var(--tone-violet)]",
    dot: "bg-[var(--tone-violet)]",
    border: "border-[var(--tone-violet)]",
  },
  orange: {
    icon: "text-[var(--tone-orange)]",
    chip: "bg-[var(--tone-orange-subtle)] text-[var(--tone-orange)]",
    dot: "bg-[var(--tone-orange)]",
    border: "border-[var(--tone-orange)]",
  },
  rose: {
    icon: "text-[var(--tone-rose)]",
    chip: "bg-[var(--tone-rose-subtle)] text-[var(--tone-rose)]",
    dot: "bg-[var(--tone-rose)]",
    border: "border-[var(--tone-rose)]",
  },
  neutral: {
    icon: "text-[var(--color-text-tertiary)]",
    chip: "bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)]",
    dot: "bg-[var(--color-text-tertiary)]",
    border: "border-[var(--color-border-default)]",
  },
};

/** tone → Tailwind 类查表（字段语义见 {@link TONE_CLASSES}）。 */
export function toneClass(tone: IconTone): { icon: string; chip: string; dot: string; border: string } {
  return TONE_CLASSES[tone];
}

/** 工具名 → 语义色调（分类口径复用 toolNames.ts 的工具集合，避免两处漂移）。 */
export function toolTone(toolName: string): IconTone {
  if (!toolName || parseMcpToolName(toolName)) return "neutral";
  if (SUBAGENT_TOOLS.has(toolName)) return "rose";
  if (CREATIVE_TOOLS.has(toolName)) return "rose";
  if (SCREENSHOT_TOOLS.has(toolName)) return "rose";
  if (COMFY_TOOLS.has(toolName)) return "violet";
  if (NAVIGATION_TOOLS.has(toolName)) return "cyan";
  if (SHELL_TOOLS.has(toolName)) return "amber";
  switch (toolName) {
    case "AskUserQuestion":
      return "orange";
    case "TodoWrite":
    case "EnterPlanMode":
    case "ProposePlan":
      return "violet";
    case "Skill":
      return "orange";
    case "AnalyzeImage":
      return "rose";
    case "Glob":
    case "Grep":
    case "ToolSearch":
    case "ToolSuggest":
      return "cyan";
    default:
      break;
  }
  // 前缀族：文件/PDF → blue；浏览器/内置浏览器 → cyan；任务计划/共识 → violet。
  if (FILE_TOOLS.has(toolName) || toolName.startsWith("Pdf")) return "blue";
  if (toolName.startsWith("BrowserControl") || toolName.startsWith("BuiltinBrowser")) return "cyan";
  if (toolName.startsWith("TeamTask") || toolName.startsWith("Consensus")) return "violet";
  return "neutral";
}

/** 工具名 → 分类图标（StepRow 等分支行的 12px 前缀图标）。 */
export function toolGlyph(toolName: string): LucideIcon {
  if (!toolName || parseMcpToolName(toolName)) return Puzzle;
  if (SUBAGENT_TOOLS.has(toolName)) return Bot;
  if (CREATIVE_TOOLS.has(toolName)) return Sparkles;
  // 桌面操控（computer use）语义是「操作这台电脑」，用显示器图标而非相机；
  // 浏览器截图类工具仍归相机（SCREENSHOT_TOOLS 的相机分支）。
  if (toolName === "computer" || toolName === "ComputerUse") return Monitor;
  if (SCREENSHOT_TOOLS.has(toolName)) return Camera;
  if (COMFY_TOOLS.has(toolName)) return Workflow;
  if (SHELL_TOOLS.has(toolName)) return SquareTerminal;
  if (NAVIGATION_TOOLS.has(toolName)) return Globe;
  switch (toolName) {
    case "AskUserQuestion":
      return MessageCircleQuestion;
    case "TodoWrite":
    case "EnterPlanMode":
    case "ProposePlan":
      return ListTodo;
    case "Skill":
      return Zap;
    case "ViewImage":
      return ImageIcon;
    case "Glob":
    case "Grep":
    case "ToolSearch":
    case "ToolSuggest":
      return Search;
    default:
      break;
  }
  if (FILE_TOOLS.has(toolName) || toolName.startsWith("Pdf")) return FileText;
  if (toolName.startsWith("BrowserControl") || toolName.startsWith("BuiltinBrowser")) return Globe;
  return Wrench;
}

/** 产物类型 → 语义色调（产物卡片 / 生成列表共用：文档 blue、表格 green、幻灯 amber、图片 cyan、视频 rose、代码 violet）。 */
export function artifactTone(artifactType: string): IconTone {
  switch (artifactType) {
    case "image":
      return "cyan";
    case "video":
      return "rose";
    case "audio":
      return "orange";
    case "html":
      return "cyan";
    case "code":
      return "violet";
    case "spreadsheet":
      return "green";
    case "word":
    case "markdown":
    case "text":
      return "blue";
    default:
      return "neutral";
  }
}

/** 文件名 → 类型字形（VSCode Material 风格：按类别区分图标字形，而不只是颜色）。 */
export function fileTypeIcon(fileName: string): LucideIcon {
  const dot = fileName.lastIndexOf(".");
  if (dot <= 0) return File;
  const ext = fileName.slice(dot + 1).toLowerCase();
  if (!ext) return File;
  if (ext === "rs" || ext === "py") return FileCode;
  switch (ext) {
    // 代码 / Web → FileCode
    case "ts":
    case "tsx":
    case "js":
    case "jsx":
    case "mjs":
    case "cjs":
    case "mts":
    case "cts":
    case "java":
    case "kt":
    case "kts":
    case "swift":
    case "c":
    case "h":
    case "cpp":
    case "hpp":
    case "cs":
    case "go":
    case "php":
    case "rb":
    case "dart":
    case "lua":
    case "sql":
    case "html":
    case "htm":
    case "css":
    case "scss":
    case "less":
    case "vue":
    case "svelte":
    case "sh":
    case "bash":
    case "zsh":
    case "ps1":
    case "bat":
    case "cmd":
      return FileCode;
    // 配置/数据 → FileJson
    case "json":
    case "jsonc":
    case "yaml":
    case "yml":
    case "toml":
    case "ini":
    case "env":
    case "lock":
    case "xml":
    case "properties":
      return FileJson;
    // 图片 → FileImage
    case "png":
    case "jpg":
    case "jpeg":
    case "gif":
    case "webp":
    case "svg":
    case "ico":
    case "bmp":
      return FileImage;
    // 视频 → FileVideo
    case "mp4":
    case "mov":
    case "avi":
    case "mkv":
    case "webm":
      return FileVideo;
    // 音频 → FileAudio
    case "mp3":
    case "wav":
    case "flac":
    case "ogg":
    case "m4a":
      return FileAudio;
    // 表格 → FileSpreadsheet
    case "xlsx":
    case "xls":
    case "csv":
      return FileSpreadsheet;
    // 压缩包 → FileArchive
    case "zip":
    case "rar":
    case "7z":
    case "tar":
    case "gz":
      return FileArchive;
    // 文档（含 md/txt 等文本）→ FileText
    default:
      return FileText;
  }
}

/** 文件名 → 语义色调（VSCode Material 风格的克制版；md/txt 等文本保持灰阶）。 */
export function fileTypeTone(fileName: string): IconTone {
  const dot = fileName.lastIndexOf(".");
  if (dot <= 0) return "neutral";
  const ext = fileName.slice(dot + 1).toLowerCase();
  if (!ext) return "neutral";
  if (ext === "rs") return "orange";
  if (ext === "py") return "green";
  switch (ext) {
    // 代码 → blue
    case "ts":
    case "tsx":
    case "js":
    case "jsx":
    case "mjs":
    case "cjs":
    case "mts":
    case "cts":
    case "java":
    case "kt":
    case "kts":
    case "swift":
    case "c":
    case "h":
    case "cpp":
    case "hpp":
    case "cs":
    case "go":
    case "php":
    case "rb":
    case "dart":
    case "lua":
    case "sql":
    case "sh":
    case "bash":
    case "zsh":
    case "ps1":
    case "bat":
    case "cmd":
      return "blue";
    // 配置/数据 → amber
    case "json":
    case "jsonc":
    case "yaml":
    case "yml":
    case "toml":
    case "ini":
    case "env":
    case "lock":
    case "xml":
    case "properties":
      return "amber";
    // Web → cyan
    case "html":
    case "htm":
    case "css":
    case "scss":
    case "less":
    case "vue":
    case "svelte":
      return "cyan";
    // 图片/视频 → rose
    case "png":
    case "jpg":
    case "jpeg":
    case "gif":
    case "webp":
    case "svg":
    case "ico":
    case "bmp":
    case "mp4":
    case "mov":
    case "avi":
    case "mkv":
    case "webm":
      return "rose";
    // 音频 → orange
    case "mp3":
    case "wav":
    case "flac":
    case "ogg":
    case "m4a":
      return "orange";
    // 表格 → green
    case "xlsx":
    case "xls":
    case "csv":
      return "green";
    // 文档 → blue
    case "doc":
    case "docx":
    case "pdf":
    case "ppt":
    case "pptx":
      return "blue";
    // 压缩包 → amber
    case "zip":
    case "rar":
    case "7z":
    case "tar":
    case "gz":
      return "amber";
    default:
      // md / txt 等纯文本保持灰阶（方案约定），避免整树过度着色
      return "neutral";
  }
}
