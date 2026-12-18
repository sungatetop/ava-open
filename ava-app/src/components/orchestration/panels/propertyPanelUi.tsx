// 属性面板共享表单基础：字段容器、输入框类名、字符串/数字取值助手。
// 从 PropertyPanel 抽出（P1-2 文件规模治理），供各节点配置编辑器复用。
import { Info } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";

/** 表单字段容器（hint 以 tooltip 形式挂在 label 的信息图标上）。 */
export function Field({ label, children, hint }: { label: string; children: React.ReactNode; hint?: string }) {
  return (
    <div className="mb-3">
      <label className="mb-1 flex items-center gap-1 text-11 font-semibold text-[var(--color-text-secondary)]">
        {label}
        {hint && (
          <Tooltip content={hint} variant="multiline">
            <span className="flex cursor-help">
              <Info size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
            </span>
          </Tooltip>
        )}
      </label>
      {children}
    </div>
  );
}

/** 面板内输入控件的统一外观。 */
export const inputCls =
  "w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

/** 从 config 读字符串（非字符串一律视为空串）。 */
export function str(config: Record<string, unknown>, key: string): string {
  const v = config[key];
  return typeof v === "string" ? v : "";
}

/** 从 config 读数字（非数字回退默认值）。 */
export function num(config: Record<string, unknown>, key: string, def: number): number {
  const v = config[key];
  return typeof v === "number" ? v : def;
}

/** 从 config 读字符串数组（非数组视为空）。 */
export function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}
