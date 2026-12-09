/**
 * 文件类 Artifact 的稳定键与 id：以「工作区根 + 文件路径」共同派生。
 *
 * 此前文件标签只按 `filePath` 去重与命名 id，跨工作区同名相对路径会互相命中
 * （团队 A 打开的 `docs/a.md` 在团队 B 被直接复用并展示 A 的内容），且 id
 * 用 `Date.now()+random` 无法稳定识别同一文件。统一走本模块后：
 * - 去重键 = 工作区根 + 路径，跨工作区互不干扰；
 * - id 稳定可预测，同一文件的重复打开必然命中同一标签。
 */

/** 工作区根归一：去首尾空白与结尾路径分隔符（`C:\ws\` 与 `C:\ws` 视为同一根）。 */
function normalizeWorkspaceRoot(workspacePath: string | undefined): string {
  return (workspacePath ?? "").trim().replace(/[\\/]+$/, "");
}

/** 文件标签去重键（同时用作标签 id）。 */
export function artifactFileId(workspacePath: string | undefined, filePath: string): string {
  return `file:${normalizeWorkspaceRoot(workspacePath)}::${filePath}`;
}
