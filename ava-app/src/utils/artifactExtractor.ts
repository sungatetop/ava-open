// 会话产物路径工具：把文件路径映射为可打开的 SessionArtifact。
// - sessionArtifactFromPath：任意路径（本地/远程/file://）→ 稳定 id 的产物对象；
// - decodeFileUri：file:// URI 解码为磁盘路径；
// - 按扩展名推断类型（Canvas 渲染器拆分），normalizeKey 供跨来源去重。
// 产物「来源提取」（从工具结果启发式收集路径）已随交付口径统一移除：
// 会话产物只认 Present 显式交付（见 utils/deliverables.ts）。

import { ArtifactType } from "../types/canvas";

export interface SessionArtifact {
  id: string;
  name: string;
  path: string;
  type: ArtifactType;
  /** 关联工具名 */
  toolName?: string;
  /** 预览 URL（http / data 开头时） */
  previewUrl?: string;
  /** 是否远程/内联资源（不需要走本地文件读取） */
  remote: boolean;
}

/** 路径规范化 key（分隔符统一 + 盘符大写 + 小写），供跨来源按 path 去重。 */
export function normalizeKey(path: string): string {
  return path
    .replace(/\\/g, "/")
    .replace(/\/+/g, "/")
    .replace(/^([a-z]):/i, (_m, d: string) => `${d.toUpperCase()}:`)
    .trim()
    .toLowerCase();
}

export function isRemote(value: string): boolean {
  return /^(https?:\/\/|data:|blob:|asset:|file:)/i.test(value.trim());
}

function extToType(ext: string): ArtifactType {
  const e = ext.toLowerCase();
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico"].includes(e)) return "image";
  if (["mp4", "webm", "mov", "avi", "mkv", "gifv"].includes(e)) return "video";
  if (["mp3", "wav", "ogg", "flac", "m4a", "aac"].includes(e)) return "audio";
  if (["html", "htm"].includes(e)) return "html";
  // pdf 独立映射：Canvas 的 PdfContent 用内置 PDF 查看器渲染；误映射为 word 会走 docx 渲染失败。
  if (e === "pdf") return "pdf";
  // Office 家族按 Canvas 渲染器拆分：xlsx/xls → spreadsheet（base64 管线）、
  // pptx → slides（SlidesViewer）、doc/docx → word（WordEditor）。
  if (["xls", "xlsx"].includes(e)) return "spreadsheet";
  if (["ppt", "pptx"].includes(e)) return "slides";
  if (["doc", "docx"].includes(e)) return "word";
  // 代码 / 标记语言：统一按代码查看（Monaco 只读或可编辑）。
  // 清单须与 iconTones 的代码字形清单保持一致，遗漏扩展名会落到 "file"，
  // 导致文件树打开时不预读内容、渲染成工作台首页（如曾经的 .mjs / .cjs）。
  if ([
    "py", "js", "mjs", "cjs", "mts", "cts", "ts", "tsx", "jsx", "java", "kt", "kts", "swift",
    "c", "h", "cpp", "hpp", "cs", "go", "rs", "rb", "php", "dart", "lua", "sql",
    "css", "scss", "less", "vue", "svelte", "sh", "bash", "zsh", "ps1", "bat", "cmd",
  ].includes(e)) return "code";
  // json/xml/yaml 等结构化文本与配置文件同样按代码查看。
  // 点号开头的 dotfile（.gitignore / .editorconfig 等）经 extOf 取到的是去掉点号的
  // 名字，同样按配置文件处理，否则会落到 "file" 渲染成工作台首页。
  if ([
    "json", "jsonc", "xml", "yaml", "yml", "toml", "ini", "env", "properties",
    "gitignore", "gitattributes", "dockerignore", "editorconfig", "npmrc", "htaccess",
  ].includes(e)) return "code";
  if (["csv", "tsv"].includes(e)) return "spreadsheet";
  if (["md", "markdown"].includes(e)) return "markdown";
  if (["txt", "log"].includes(e)) return "text";
  return "file";
}

/**
 * 依据文件名（扩展名）推断 Canvas artifact 类型，统一供 Canvas 文件树、
 * 群聊附件等打开入口使用（避免各入口映射表漂移不一致）。
 */
export function artifactTypeOf(name: string): ArtifactType {
  return extToType(extOf(name)) || "text";
}

/** 依据文件名推断代码编辑语言（type === "code" 时传给编辑器）。 */
export function langOf(name: string): string {
  const map: Record<string, string> = {
    js: "javascript", mjs: "javascript", cjs: "javascript",
    ts: "typescript", mts: "typescript", cts: "typescript", tsx: "typescript", jsx: "javascript",
    py: "python", rs: "rust", go: "go", java: "java", c: "c", cpp: "cpp",
    cs: "csharp", php: "php", rb: "ruby", kt: "kotlin", kts: "kotlin",
    swift: "swift", dart: "dart", lua: "lua", h: "c", hpp: "cpp",
    css: "css", scss: "scss", less: "less", vue: "html", svelte: "html",
    html: "html", htm: "html", xml: "xml",
    json: "json", jsonc: "json", yaml: "yaml", yml: "yaml", sql: "sql",
    sh: "shell", bash: "shell", zsh: "shell", ps1: "powershell", bat: "bat", cmd: "bat",
    md: "markdown", markdown: "markdown", toml: "ini", ini: "ini",
    env: "ini", properties: "ini", log: "plaintext", txt: "plaintext",
  };
  return map[extOf(name)] || "plaintext";
}

export function fileName(path: string): string {
  const clean = path.split(/[\\/]/).pop() || path;
  return clean.split("?")[0];
}

function extOf(path: string): string {
  const base = fileName(path);
  const idx = base.lastIndexOf(".");
  return idx >= 0 ? base.slice(idx + 1) : "";
}

/** 截取字符串中第一个平衡的 JSON 对象（{...}），容忍结果正文里的前后缀文本。 */
export function extractJsonObject(s: string): string | null {
  const start = s.indexOf("{");
  if (start < 0) return null;
  let depth = 0;
  let inStr = false;
  let esc = false;
  for (let i = start; i < s.length; i++) {
    const ch = s[i];
    if (inStr) {
      if (esc) esc = false;
      else if (ch === "\\") esc = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') inStr = true;
    else if (ch === "{") depth++;
    else if (ch === "}") {
      depth--;
      if (depth === 0) return s.slice(start, i + 1);
    }
  }
  return null;
}

/** Canvas 文本类类型集合：content 按文本预读后直接渲染（html 预读源码注入 iframe srcDoc）。
 *  spreadsheet 不在此列——csv/tsv 是文本需预读，xlsx/xls 是二进制须保持路径，由 isTextReadable 细分。
 *  file 在此列：未识别扩展名的真实文件按纯文本尝试读取，读失败由渲染层展示失败提示，
 *  避免落到工作台首页造成「文件打不开」的错觉。 */
const TEXT_TYPES = new Set<ArtifactType>(["markdown", "code", "react", "text", "html", "file"]);

/** 该产物是否按文本预读内容：spreadsheet 按扩展名细分（csv/tsv 文本预读，
 *  xlsx/xls 二进制保持路径经 SpreadsheetContent 的 base64 管线加载）。
 *  openInCanvas / 文件树打开 / 分组会话等所有「打开进 Canvas」入口统一用此判定。 */
export function isTextReadable(type: ArtifactType, path?: string): boolean {
  if (type !== "spreadsheet") return TEXT_TYPES.has(type);
  const ext = path?.split(".").pop()?.toLowerCase() ?? "";
  return ext === "csv" || ext === "tsv";
}

// file:///C:/a%20b/x.txt → C:/a b/x.txt：去 scheme、剥 Windows 盘符前斜杠、解码转义。
// 模型回复/工具参数可能携带 file:// URI 形式的文件引用，统一在此解码为磁盘路径，
// 避免 isRemote 把 file: 误判为远程资源而跳过本地读取（Canvas 内容退化为 URI 字符串）。
export function decodeFileUri(p: string): string {
  if (!/^file:\/\//i.test(p)) return p;
  let out = decodeURIComponent(p.replace(/^file:\/\//i, ""));
  if (/^\/[A-Za-z]:\//.test(out)) out = out.slice(1);
  return out;
}

/** 把任意文件路径（本地路径或远程 URL）构造为 SessionArtifact；空路径返回 null。
 *  id 为路径规范化后的稳定 key，调用方可据此去重。 */
export function sessionArtifactFromPath(rawPath: string, toolName?: string): SessionArtifact | null {
  const path = decodeFileUri(rawPath.trim().replace(/^["']|["']$/g, ""));
  if (!path) return null;
  const remote = isRemote(path);
  return {
    id: `art-${normalizeKey(path)}`,
    name: fileName(path) || path,
    path,
    type: extToType(extOf(path)) || "file",
    toolName,
    previewUrl: remote ? path : undefined,
    remote,
  };
}
