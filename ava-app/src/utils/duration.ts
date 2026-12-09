// 耗时格式化：毫秒 → 850ms / 12.3s / 1分2s（编排运行/节点耗时展示共用）。

/** 毫秒 → 人类可读耗时文案。 */
export function fmtDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const totalSec = ms / 1000;
  if (totalSec < 60) return `${totalSec.toFixed(1)}s`;
  const min = Math.floor(totalSec / 60);
  return `${min}分${Math.round(totalSec % 60)}s`;
}
