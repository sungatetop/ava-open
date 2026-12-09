import { useCallback, useEffect, useState } from "react";

/** 对话排版偏好：字号 / 字体 / 栏宽（对齐 QoderWork、Codex Desktop 的对话排版设置能力）。 */
export type ChatFontSize = "sm" | "md" | "lg";
export type ChatFontFamily = "sans" | "serif";
export type ChatWidth = "standard" | "wide";

export interface ChatTypography {
  fontSize: ChatFontSize;
  fontFamily: ChatFontFamily;
  width: ChatWidth;
}

export const DEFAULT_CHAT_TYPOGRAPHY: ChatTypography = {
  fontSize: "md",
  fontFamily: "sans",
  width: "standard",
};

const STORAGE_KEY = "ava.chat.typography";

const FONT_SIZE_PX: Record<ChatFontSize, string> = {
  sm: "13.5px",
  md: "14.5px",
  lg: "16px",
};
const MAX_WIDTH_PX: Record<ChatWidth, string> = {
  standard: "800px",
  wide: "960px",
};
const FONT_FAMILY_VALUE: Record<ChatFontFamily, string> = {
  sans: "var(--font-main)",
  serif: "var(--font-serif)",
};

function pick<T extends string>(value: unknown, allowed: Record<T, string>, fallback: T): T {
  return typeof value === "string" && (value as T) in allowed ? (value as T) : fallback;
}

function readTypography(): ChatTypography {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_CHAT_TYPOGRAPHY;
    const parsed = JSON.parse(raw) as Partial<ChatTypography>;
    return {
      fontSize: pick(parsed.fontSize, FONT_SIZE_PX, DEFAULT_CHAT_TYPOGRAPHY.fontSize),
      fontFamily: pick(parsed.fontFamily, FONT_FAMILY_VALUE, DEFAULT_CHAT_TYPOGRAPHY.fontFamily),
      width: pick(parsed.width, MAX_WIDTH_PX, DEFAULT_CHAT_TYPOGRAPHY.width),
    };
  } catch {
    return DEFAULT_CHAT_TYPOGRAPHY;
  }
}

/** 将偏好写入 documentElement 内联样式，覆盖 design-tokens 的 :root 默认值。 */
function applyTypography(t: ChatTypography) {
  const root = document.documentElement;
  root.style.setProperty("--chat-font-family", FONT_FAMILY_VALUE[t.fontFamily]);
  root.style.setProperty("--chat-font-size", FONT_SIZE_PX[t.fontSize]);
  root.style.setProperty("--chat-max-width", MAX_WIDTH_PX[t.width]);
}

/** 应用启动时挂载：应用已持久化的对话排版偏好（不订阅状态）。 */
export function useChatTypographyApply() {
  useEffect(() => {
    applyTypography(readTypography());
  }, []);
}

/** 设置页使用：读写对话排版偏好，变更即时生效并持久化到 localStorage。 */
export function useChatTypography() {
  const [typography, setTypography] = useState<ChatTypography>(readTypography);

  useEffect(() => {
    applyTypography(typography);
    localStorage.setItem(STORAGE_KEY, JSON.stringify(typography));
  }, [typography]);

  const update = useCallback((patch: Partial<ChatTypography>) => {
    setTypography((t) => ({ ...t, ...patch }));
  }, []);

  return { typography, update };
}
