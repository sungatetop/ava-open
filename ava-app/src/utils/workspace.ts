/** 取路径的最终目录/文件名（兼容 Windows 反斜杠与 POSIX 斜杠）。 */
export function basename(path: string): string {
  if (!path) return "";
  const trimmed = path.replace(/[\\/]+$/, ""); // 去掉末尾分隔符
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

/**
 * 去除 Windows 目录选择器返回的 verbatim 路径前缀 `\\?\`（及 `\\?\UNC\`）。
 * 该前缀仅用于底层 API，展示与存储时应保留普通路径形式。
 */
export function normalizePath(path: string): string {
  if (!path) return path;
  if (path.startsWith("\\\\?\\UNC\\")) return path.slice(8);
  if (path.startsWith("\\\\?\\")) return path.slice(4);
  return path;
}
