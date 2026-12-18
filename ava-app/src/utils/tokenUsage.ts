// 提示缓存计量与格式化：缓存命中率的唯一派生入口 + token 数展示口径（ADR-016）。
//
// 口径纪律（见 docs/ava-app/references/glossary-prompt-cache.md）：
// - 分母恒为三桶之和（未缓存输入 + 缓存读取 + 缓存写入），不得只用 input + cached；
// - 比率只派生不存储、不下发，任何展示面都必须走 cacheHitRate；
// - 部分命中不得进位成 100%，由 formatCacheHitPercent 保证。

import type { TokenUsage } from "../types/engine";

/** 派生命中率所需的三桶字段（TokenUsage 的子集，便于对 stepUsage 等局部结构复用）。 */
export type CacheBuckets = Pick<TokenUsage, "input_tokens" | "cache_read_tokens" | "cache_write_tokens">;

/**
 * 缓存命中率 = 缓存读取 ÷（未缓存输入 + 缓存读取 + 缓存写入）。
 *
 * 返回 `null` 表示「无缓存活动」（三桶全零），调用方必须整块隐藏而非显示 0%。
 */
export function cacheHitRate(buckets: CacheBuckets): number | null {
  const read = Math.max(0, buckets.cache_read_tokens);
  const write = Math.max(0, buckets.cache_write_tokens);
  const prompt = Math.max(0, buckets.input_tokens) + read + write;
  if (prompt === 0) return null;
  return Math.min(1, read / prompt);
}

/**
 * 命中率 → 展示文案：0 位小数；四舍五入会得到 100% 但并非全命中时逐级提升精度
 * （`99.5%` → `99.95%`），避免把部分命中显示成全覆盖。
 */
export function formatCacheHitPercent(rate: number): string {
  const percent = Math.min(1, Math.max(0, rate)) * 100;
  const rounded = Math.round(percent);
  if (rounded < 100) return `${rounded}%`;
  if (percent >= 100) return "100%";
  for (const digits of [1, 2]) {
    const text = percent.toFixed(digits);
    if (Number(text) < 100) return `${text}%`;
  }
  return "99.99%";
}

/** token 数缩写：`850` / `1.5k` / `12.3k` / `105k` / `1.2M`。 */
export function formatTokens(tokens: number): string {
  const abs = Math.abs(tokens);
  if (abs < 1_000) return `${Math.round(tokens)}`;
  if (abs < 1_000_000) return `${abbreviate(tokens / 1_000, abs < 100_000)}k`;
  return `${abbreviate(tokens / 1_000_000, abs < 100_000_000)}M`;
}

/** 三桶逐项累加（会话累计 / 轮级汇总共用）；`prev` 为 null 时以 `delta` 起算。 */
export function sumCacheBuckets(prev: CacheBuckets | null, delta: CacheBuckets): CacheBuckets {
  if (!prev) {
    return {
      input_tokens: delta.input_tokens,
      cache_read_tokens: delta.cache_read_tokens,
      cache_write_tokens: delta.cache_write_tokens,
    };
  }
  return {
    input_tokens: prev.input_tokens + delta.input_tokens,
    cache_read_tokens: prev.cache_read_tokens + delta.cache_read_tokens,
    cache_write_tokens: prev.cache_write_tokens + delta.cache_write_tokens,
  };
}

/** 完整用量逐项累加（含输出与成本）：会话累计器用，与三桶累加保持同一口径。 */
export function addUsage(prev: TokenUsage | null, delta: TokenUsage): TokenUsage {
  if (!prev) return { ...delta };
  return {
    input_tokens: prev.input_tokens + delta.input_tokens,
    output_tokens: prev.output_tokens + delta.output_tokens,
    cached_tokens: prev.cached_tokens + delta.cached_tokens,
    cache_read_tokens: prev.cache_read_tokens + delta.cache_read_tokens,
    cache_write_tokens: prev.cache_write_tokens + delta.cache_write_tokens,
    cost_usd: prev.cost_usd + delta.cost_usd,
  };
}

/** 精确 token 数：千分位（用于明细与 tooltip）。 */
export function formatExactTokens(tokens: number): string {
  return Math.round(tokens).toLocaleString("en-US");
}

/** 保留 1 位小数（`withDecimal` 为 false 时取整），并去掉多余的 `.0`。 */
function abbreviate(value: number, withDecimal: boolean): string {
  const text = withDecimal ? value.toFixed(1) : value.toFixed(0);
  return text.replace(/\.0$/, "");
}
