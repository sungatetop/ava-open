import { Database } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import { useUsageDisplayMode } from "../../../hooks/useUsageDisplay";
import type { TokenUsage } from "../../../types/engine";
import { cacheHitRate, formatCacheHitPercent, formatExactTokens } from "../../../utils/tokenUsage";

interface CacheHitChipProps {
  /** 本会话累计用量（live-only）；null 表示本会话尚未产生用量（历史回读无此数据）。 */
  usage: TokenUsage | null;
}

/**
 * 输入区缓存命中 chip（ADR-016 D3 第一展示面 / D6 会话级明细入口）：
 * 常驻显示本会话累计命中率。三桶全零（无缓存活动）时整块隐藏，不显示 0%（D2）；
 * 详细档附「读 / 写 / 未缓存输入」明细 tooltip（multiline 最多 3 行，故压成 2 行）。
 */
export function CacheHitChip({ usage }: CacheHitChipProps) {
  const mode = useUsageDisplayMode();
  const rate = usage ? cacheHitRate(usage) : null;
  if (!usage || rate === null) return null;
  const percent = formatCacheHitPercent(rate);
  const chip = (
    <span className="flex h-7 shrink-0 items-center gap-1 rounded-[var(--radius-md)] px-1.5 text-12 font-medium text-[var(--color-text-tertiary)]">
      <Database size={13} className="shrink-0" />
      <span className="font-mono">{percent}</span>
      <span className="input-tool-btn-label">缓存命中</span>
    </span>
  );
  if (mode === "concise") return chip;
  const promptTokens = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
  return (
    <Tooltip
      side="top"
      variant="multiline"
      content={
        <>
          本会话累计命中 {percent}（缓存读 {formatExactTokens(usage.cache_read_tokens)} / 写{" "}
          {formatExactTokens(usage.cache_write_tokens)}）
          <br />
          未缓存输入 {formatExactTokens(usage.input_tokens)} · 输入合计 {formatExactTokens(promptTokens)}
        </>
      }
    >
      {chip}
    </Tooltip>
  );
}
