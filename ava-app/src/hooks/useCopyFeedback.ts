import { useCallback, useEffect, useRef, useState } from "react";

/**
 * 复制反馈（UI 规范 R10）：包装 navigator.clipboard.writeText，
 * 成功后置 copied=true，对勾 2.5s 后自隐；卸载/重复复制自动清理定时器。
 */
export function useCopyFeedback(timeoutMs = 2500) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    },
    [],
  );

  const copyText = useCallback(
    async (text: string): Promise<boolean> => {
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        return false;
      }
      setCopied(true);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => setCopied(false), timeoutMs);
      return true;
    },
    [timeoutMs],
  );

  return { copied, copyText };
}
