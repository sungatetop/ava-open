// 行级 diff 计算：把文件工具结果的结构化前后文本（WriteFile {before, after} /
// EditFile {old, new}）变换为变更行序列，供「文件变更」卡片着色渲染。
// 口径对齐 dsh 行内 diff 卡片（oldText/newText → 变更行）：仅输出增/删行，
// 不夹带上下文行；超大输入退化为整段替换块，渲染行数截断但计数保持全量。

/** 单个变更行：kind 区分增/删，text 为去掉符号的行内容。 */
export interface DiffLine {
  kind: "add" | "del";
  text: string;
}

/** 行级 diff 结果：lines 为渲染序列（可能截断），added/removed 为全量计数。 */
export interface LineDiffResult {
  lines: DiffLine[];
  added: number;
  removed: number;
  truncated: boolean;
}

/** 中段 LCS 单元格预算：超出即退化为整段替换（先删后增），保证确定性耗时上界。 */
const MAX_LCS_CELLS = 250_000;

/** 渲染行数上限：超出截断，卡片内以提示行标注。 */
export const MAX_DIFF_LINES = 400;

/** 归一化拆行：统一 CRLF，去掉末尾换行产生的空尾行。 */
function splitLines(text: string | null | undefined): string[] {
  if (!text) return [];
  return text.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n");
}

/** 中段变更序列：LCS 配对（公共行跳过）；预算超限或空侧时整段替换。 */
function diffOps(a: string[], b: string[]): DiffLine[] {
  const n = a.length;
  const m = b.length;
  if (n === 0) return b.map((text) => ({ kind: "add" as const, text }));
  if (m === 0) return a.map((text) => ({ kind: "del" as const, text }));
  if (n * m > MAX_LCS_CELLS) {
    return [
      ...a.map((text) => ({ kind: "del" as const, text })),
      ...b.map((text) => ({ kind: "add" as const, text })),
    ];
  }
  // dp[i*(m+1)+j] = LCS 长度（a[i:] 与 b[j:]），自底向上填充后线性回溯。
  const width = m + 1;
  const dp = new Int32Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i * width + j] =
        a[i] === b[j]
          ? dp[(i + 1) * width + j + 1] + 1
          : Math.max(dp[(i + 1) * width + j], dp[i * width + j + 1]);
    }
  }
  const ops: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      i++;
      j++;
    } else if (dp[(i + 1) * width + j] >= dp[i * width + j + 1]) {
      ops.push({ kind: "del", text: a[i++] });
    } else {
      ops.push({ kind: "add", text: b[j++] });
    }
  }
  while (i < n) ops.push({ kind: "del", text: a[i++] });
  while (j < m) ops.push({ kind: "add", text: b[j++] });
  return ops;
}

/** 计算前后文本的行级 diff：公共前后缀裁剪把变更收敛到中段，仅保留变更行。
 *  before/after 为 null（新建/清空）时按空文本处理。 */
export function computeLineDiff(
  before: string | null | undefined,
  after: string | null | undefined,
  maxLines: number = MAX_DIFF_LINES,
): LineDiffResult {
  const a = splitLines(before);
  const b = splitLines(after);
  const minLen = Math.min(a.length, b.length);
  let start = 0;
  while (start < minLen && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const ops = diffOps(a.slice(start, endA), b.slice(start, endB));
  const added = ops.reduce((acc, line) => (line.kind === "add" ? acc + 1 : acc), 0);
  const removed = ops.length - added;
  return {
    lines: ops.length > maxLines ? ops.slice(0, maxLines) : ops,
    added,
    removed,
    truncated: ops.length > maxLines,
  };
}
