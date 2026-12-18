/** 分类 tone → tile 配色（inline style，规避 Tailwind 插值类名扫描限制）。 */
export function toneTileStyle(tone: string): React.CSSProperties {
  return { background: `var(--tone-${tone}-subtle)`, color: `var(--tone-${tone})` };
}

/**
 * cron → 人类可读调度描述（UX 报告 V5：模板卡/任务卡直接展示裸 CRON
 * 表达式对新用户不可读）。覆盖本系统生成器产出的两类形态：
 * 间隔形态（星号开头 + 数字 + 单位后缀，如「每 10 小时」）与每日/每周
 * 形态（6 字段且周位为星号或问号，如「每天 10:30」「每周五 17:00」）；
 * 其余（自定义 cron）原样返回，由 tooltip 承载完整表达式。
 */
export function describeCron(cron: string): string {
  if (cron.startsWith("*/")) {
    const unitChar = cron.charAt(cron.length - 1);
    const val = parseInt(cron.substring(2, cron.length - 1), 10);
    const unitLabel =
      unitChar === "s"
        ? "秒"
        : unitChar === "m"
          ? "分钟"
          : unitChar === "h"
            ? "小时"
            : unitChar === "d"
              ? "天"
              : null;
    if (val > 0 && unitLabel) {
      return `每 ${val} ${unitLabel}`;
    }
    return cron;
  }
  const parts = cron.split(/\s+/);
  if (parts.length >= 6) {
    const time = `${parts[2].padStart(2, "0")}:${parts[1].padStart(2, "0")}`;
    const dow = parts[5];
    if (dow === "*" || dow === "?") {
      return `每天 ${time}`;
    }
    if (/^[1-7]$/.test(dow)) {
      return `每周${"一二三四五六日"[Number(dow) - 1]} ${time}`;
    }
  }
  return cron;
}

/** 卡片 tooltip：可读化成功时同时给出可读描述与原始 CRON，失败仅原始表达式。 */
export function cronTooltip(cron: string): string {
  const readable = describeCron(cron);
  return readable === cron ? `CRON：${cron}` : `调度：${readable}（CRON：${cron}）`;
}
