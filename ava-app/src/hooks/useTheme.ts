import { useCallback, useEffect, useState } from "react";

/** 主题偏好：三态（浅色 / 深色 / 跟随系统）。 */
export type ThemePreference = "light" | "dark" | "system";

/** 实际生效的主题（system 偏好下由系统配色解析得出）。 */
export type ResolvedTheme = "light" | "dark";

const STORAGE_KEY = "theme";
const DARK_QUERY = "(prefers-color-scheme: dark)";

function readPreference(): ThemePreference {
  if (typeof window === "undefined") return "light";
  const raw = localStorage.getItem(STORAGE_KEY);
  return raw === "light" || raw === "dark" || raw === "system" ? raw : "light";
}

/**
 * 全局主题：偏好（light/dark/system）+ 实际生效主题。
 * - documentElement 的 data-theme 始终写入实际生效值（light/dark），供 CSS 与 Tailwind dark: 变体消费；
 * - 偏好为 system 时监听系统配色变化实时切换。
 */
export function useTheme() {
  const [preference, setPreference] = useState<ThemePreference>(readPreference);
  const [systemTheme, setSystemTheme] = useState<ResolvedTheme>(() =>
    typeof window !== "undefined" && window.matchMedia(DARK_QUERY).matches ? "dark" : "light",
  );

  // 跟随系统：监听系统配色变化
  useEffect(() => {
    if (preference !== "system") return;
    const mq = window.matchMedia(DARK_QUERY);
    const onChange = (e: MediaQueryListEvent) => setSystemTheme(e.matches ? "dark" : "light");
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, [preference]);

  // 跨窗口同步（管家悬浮窗与主窗口共享 localStorage、各自持有 hook 实例）：
  // 其他窗口修改主题偏好时跟随切换（storage 事件只在异窗口修改时触发）。
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key !== STORAGE_KEY || e.newValue == null) return;
      const next = e.newValue as ThemePreference;
      if (next === "light" || next === "dark" || next === "system") setPreference(next);
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  const theme: ResolvedTheme = preference === "system" ? systemTheme : preference;

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem(STORAGE_KEY, preference);
  }, [preference]);

  const setTheme = useCallback((next: ThemePreference) => setPreference(next), []);

  return { theme, preference, setTheme };
}
