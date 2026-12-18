import { useLayoutEffect, useRef, useState } from "react";

/**
 * 窄容器适配：按 omnibox 实际宽度逐级隐藏工具栏文字标签（最终仅保留图标），避免文字挤压换行溢出。
 * 用 ResizeObserver 而非 CSS 容器查询：容器查询的 layout containment 会把下拉的 fixed 遮罩
 * 限定在 omnibox 内，破坏"点击外部关闭"行为。
 */
export function useCompactMode() {
  const omniboxRef = useRef<HTMLDivElement | null>(null);
  const [compact, setCompact] = useState(0); // 0=完整；1=模型名缩为「模型」（V6）；2=再隐藏智能体/工作空间名；3=仅图标
  useLayoutEffect(() => {
    const el = omniboxRef.current;
    if (!el) return;
    const measure = () => {
      const w = el.clientWidth;
      setCompact(w <= 420 ? 3 : w <= 540 ? 2 : w <= 660 ? 1 : 0);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return { omniboxRef, compact };
}
