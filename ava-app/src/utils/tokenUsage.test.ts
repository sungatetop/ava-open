//! `tokenUsage` 单元测试：锁定 ADR-016 的三条口径——三桶分母、无缓存活动返回 null、
//! 部分命中不得进位成 100%（含 dsh 同样的 99.95% 用例）。

import { describe, expect, it } from "vitest";

import { cacheHitRate, formatCacheHitPercent, formatExactTokens, formatTokens } from "./tokenUsage";

describe("cacheHitRate", () => {
  it("分母为三桶之和（含缓存写入，避免 Anthropic 路径高估）", () => {
    // 900 新鲜输入 + 2400 读 + 100 写 → 2400 / 3400
    expect(
      cacheHitRate({ input_tokens: 900, cache_read_tokens: 2400, cache_write_tokens: 100 })
    ).toBeCloseTo(2400 / 3400);
  });

  it("三桶全零视为无缓存活动", () => {
    expect(cacheHitRate({ input_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 })).toBeNull();
  });

  it("仅有新鲜输入时命中率为 0（有活动、无命中）", () => {
    expect(cacheHitRate({ input_tokens: 120, cache_read_tokens: 0, cache_write_tokens: 0 })).toBe(0);
  });

  it("全命中为 1", () => {
    expect(cacheHitRate({ input_tokens: 0, cache_read_tokens: 64, cache_write_tokens: 0 })).toBe(1);
  });
});

describe("formatCacheHitPercent", () => {
  it("常规值取整", () => {
    expect(formatCacheHitPercent(0.924)).toBe("92%");
    expect(formatCacheHitPercent(0)).toBe("0%");
    expect(formatCacheHitPercent(1)).toBe("100%");
  });

  it("部分命中不得进位成 100%", () => {
    expect(formatCacheHitPercent(9995 / 10000)).toBe("99.95%");
    expect(formatCacheHitPercent(99.6 / 100)).not.toBe("100%");
    expect(formatCacheHitPercent(0.999999)).toBe("99.99%");
  });
});

describe("formatTokens", () => {
  it("按量级缩写", () => {
    expect(formatTokens(850)).toBe("850");
    expect(formatTokens(1_500)).toBe("1.5k");
    expect(formatTokens(12_345)).toBe("12.3k");
    expect(formatTokens(105_000)).toBe("105k");
    expect(formatTokens(1_200_000)).toBe("1.2M");
    expect(formatTokens(10_000)).toBe("10k");
  });
});

describe("formatExactTokens", () => {
  it("千分位", () => {
    expect(formatExactTokens(12345)).toBe("12,345");
  });
});
