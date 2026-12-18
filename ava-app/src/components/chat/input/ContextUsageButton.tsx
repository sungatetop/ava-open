import { Gauge } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import type { ContextUsage, TokenUsage } from "../../../types/engine";
import { cacheHitRate, formatCacheHitPercent } from "../../../utils/tokenUsage";

/** 上下文余量告警缓冲（对齐 claude-code：used > window − 20_000 变警告色）。 */
const CONTEXT_WARNING_BUFFER_TOKENS = 20_000;

interface ContextUsageButtonProps {
  compacting: boolean;
  isLoading: boolean;
  contextUsage: ContextUsage | null;
  /** 本会话累计用量：tooltip 追加缓存命中率（ADR-016 D3 第四展示面）；无缓存活动时不追加。 */
  sessionUsage?: TokenUsage | null;
  onCompact: () => void;
}

/**
 * 上下文占用 + 手动压缩（合并显示，对齐 claude-code /compact）：
 * 仪表盘展示占用（余量 < 20K tokens 变警示色，cc 语义），点击把历史折叠成摘要，释放窗口空间。
 */
export function ContextUsageButton({
  compacting,
  isLoading,
  contextUsage,
  sessionUsage,
  onCompact: handleCompact,
}: ContextUsageButtonProps) {
  const hitRate = sessionUsage ? cacheHitRate(sessionUsage) : null;
  const hitNote = hitRate === null ? "" : `；本会话缓存命中 ${formatCacheHitPercent(hitRate)}`;
  return (
    <Tooltip
      content={
        compacting
          ? "正在压缩上下文…"
          : contextUsage
            ? `上下文占用：${contextUsage.used_tokens.toLocaleString()} / ${contextUsage.max_tokens.toLocaleString()} tokens（${contextUsage.used_percent}%）${hitNote}，点击压缩（把历史折叠成摘要）`
            : "暂无上下文占用信息，发送消息后可压缩"
      }
      variant="multiline"
      side="top"
    >
      <button
        onClick={() => void handleCompact()}
        disabled={compacting || isLoading || !contextUsage}
        aria-label="压缩上下文"
        className={`input-tool-btn ${
          compacting
            ? "input-tool-btn-active"
            : contextUsage &&
                contextUsage.used_tokens >
                  contextUsage.max_tokens - CONTEXT_WARNING_BUFFER_TOKENS
              ? "text-[var(--color-warning)]"
              : "text-[var(--color-text-tertiary)]"
        }`}
      >
        <Gauge size={14} className={compacting ? "animate-spin" : ""} />
        {contextUsage && (
          <span className="input-tool-btn-label font-mono">{contextUsage.used_percent}%</span>
        )}
        <span className="input-tool-btn-label">{compacting ? "压缩中" : "压缩"}</span>
      </button>
    </Tooltip>
  );
}
