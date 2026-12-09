import React, { useState } from "react";
import { Eye, EyeOff, Lock } from "lucide-react";

interface AuthInputFieldProps {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  /** password 类型自带显隐切换与 Lock 图标。 */
  type?: "text" | "password";
  icon?: React.ComponentType<{ size?: number; className?: string }>;
  autoComplete?: string;
  required?: boolean;
}

/** 企业登录/注册表单输入项：样式对齐 GlassCard 既有输入框（--auth-* 令牌，亮暗主题自适应）。 */
export function AuthInputField({
  label,
  value,
  onChange,
  placeholder,
  type = "text",
  icon,
  autoComplete,
  required,
}: AuthInputFieldProps) {
  const [showPw, setShowPw] = useState(false);
  const isPassword = type === "password";
  const Icon = isPassword ? Lock : icon;
  const padding = isPassword ? "pl-[42px] pr-10" : Icon ? "pl-[42px] pr-3.5" : "px-3.5";

  return (
    <div className="mb-3.5">
      <label
        className="mb-1.5 flex items-center justify-between text-xs font-medium"
        style={{ color: "var(--auth-ink-soft)" }}
      >
        <span>{label}</span>
      </label>
      <div className="relative">
        {Icon && (
          <Icon
            size={16}
            className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
            style={{ color: "var(--auth-ink-mute)" }}
          />
        )}
        <input
          type={isPassword && showPw ? "text" : type}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={placeholder}
          autoComplete={autoComplete}
          required={required}
          className={`w-full rounded-[var(--auth-radius)] border py-3 text-sm outline-none transition-all ${padding}`}
          style={{
            background: "var(--auth-input-bg)",
            borderColor: "var(--auth-input-border)",
            color: "var(--auth-ink)",
          }}
          onFocus={(e) => {
            e.currentTarget.style.background = "var(--auth-input-bg-focus)";
            e.currentTarget.style.borderColor = "var(--auth-input-border-focus)";
            e.currentTarget.style.boxShadow = "0 0 0 4px var(--auth-input-ring)";
          }}
          onBlur={(e) => {
            e.currentTarget.style.background = "var(--auth-input-bg)";
            e.currentTarget.style.borderColor = "var(--auth-input-border)";
            e.currentTarget.style.boxShadow = "none";
          }}
        />
        {isPassword && (
          <button
            type="button"
            onClick={() => setShowPw((s) => !s)}
            aria-label={showPw ? "隐藏密码" : "显示密码"}
            className="absolute right-3 top-1/2 -translate-y-1/2 rounded p-1 transition-colors"
            style={{ color: "var(--auth-ink-mute)" }}
          >
            {showPw ? <EyeOff size={16} /> : <Eye size={16} />}
          </button>
        )}
      </div>
    </div>
  );
}
