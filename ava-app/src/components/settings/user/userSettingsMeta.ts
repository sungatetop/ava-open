// 个人中心（UserSettings）共享元数据（纯移动自 UserSettings.tsx，逻辑不变）。
// 无组件导出文件，与 UserSettingsSections.tsx（展示组件）分离：组件文件混合导出
// 函数/常量会触发 react-refresh 告警。
// 积分展示格式化移至用量统计页（components/settings/usage/UsageView.tsx）。

export interface WorkspacePrefs {
  defaultWorkspace: string;
}

export const STORAGE_KEY = "ava.user.workspace";
const DEFAULT_PREFS: WorkspacePrefs = { defaultWorkspace: "" };

/** 表单控件统一样式（与设置面板既有输入风格一致）。 */
export const INPUT_CLS =
  "h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";
export const LABEL_CLS = "mb-1 block text-xs font-medium text-[var(--color-text-tertiary)]";

export function loadPrefs(): WorkspacePrefs {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) return { ...DEFAULT_PREFS, ...JSON.parse(raw) };
  } catch {
    /* ignore */
  }
  return DEFAULT_PREFS;
}

/** 加入时间格式化（created_at 为 ISO 字符串；解析失败返回 null 不展示）。 */
export function formatJoinDate(iso: string): string | null {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${d.getFullYear()}-${mm}-${dd}`;
}

/** 新密码强度：0 无输入 / 1 过短或弱 / 2 中 / 3 强。 */
export function pwdStrength(v: string): { level: 0 | 1 | 2 | 3; label: string } {
  if (!v) return { level: 0, label: "—" };
  if (v.length < 6) return { level: 1, label: "过短（至少 6 位）" };
  const kinds = [/[a-z]/, /[A-Z]/, /[0-9]/, /[^a-zA-Z0-9]/].filter((r) => r.test(v)).length;
  if (v.length >= 10 && kinds >= 3) return { level: 3, label: "强" };
  if (kinds >= 2) return { level: 2, label: "中" };
  return { level: 1, label: "弱" };
}

/** 强度条分段填充色（按强度级别着色；0 为未输入占位，不会被选中）。 */
export const STRENGTH_FILL: Record<0 | 1 | 2 | 3, string> = {
  0: "bg-transparent",
  1: "bg-[var(--color-error)]",
  2: "bg-[var(--color-warning)]",
  3: "bg-[var(--color-success)]",
};
export const STRENGTH_TEXT: Record<0 | 1 | 2 | 3, string> = {
  0: "text-[var(--color-text-quaternary)]",
  1: "text-[var(--color-error)]",
  2: "text-[var(--color-warning)]",
  3: "text-[var(--color-success)]",
};
