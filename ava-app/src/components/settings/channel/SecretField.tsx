import { KeyRound } from "lucide-react";

interface SecretFieldProps {
  hasSecret: boolean;
  value: string;
  placeholder: string;
  onChange: (v: string) => void;
}

/** 敏感凭据输入（密文不回显，仅显示已配置状态；保存按钮统一放在卡片底部）。 */
export function SecretField({ hasSecret, value, placeholder, onChange }: SecretFieldProps) {
  return (
    <div className="flex items-center gap-2">
      <span className="flex w-20 shrink-0 items-center gap-1 text-xs text-[var(--color-text-tertiary)]">
        <KeyRound size={14} className="shrink-0" />
        {hasSecret ? "已配置" : "未配置"}
      </span>
      <input
        type="password"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="h-9 flex-1 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-all placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
      />
    </div>
  );
}
