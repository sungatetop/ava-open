---
title: 提示缓存计量术语表
description: 统一 ava-app 中提示缓存（prompt cache）相关的计量术语与显示口径，供 ADR-016 与四个展示面共用，避免同一概念在不同模块被叫成不同名字。
keywords: 术语表, prompt cache, 缓存命中率, cache_read, cache_write, uncached input
author: AI 助手
date: 2026-12-18
status: done
category: references
---

# 提示缓存计量术语表

本表是 [ADR-016](../decisions/adr-016-prompt-cache-hit-rate-display.md) 的口径依据。凡涉及缓存计量，一律使用下表术语；同义词仅供对照，不得在代码与 UI 文案中混用。

| 术语 | 同义/对照 | 定义 | ava 代码位置 |
| --- | --- | --- | --- |
| 未缓存输入（uncached input） | cache miss、fresh input | 本次请求中未命中前缀缓存、按全价计费的输入 token。**不含**缓存读取与写入部分 | `Usage.input_tokens`（[types.rs](../../../../crates/ava-providers/src/types.rs#L235-L251)） |
| 缓存读取（cache read） | cache hit、命中 | 命中已有前缀缓存、按折扣价计费的输入 token | `Usage.cache_read`；事件 `cache_read_tokens` |
| 缓存写入（cache write） | cache creation | 为后续命中而写入缓存的输入 token。OpenAI 兼容协议恒为 0，Anthropic 非零 | `Usage.cache_write`；事件 `cache_write_tokens` |
| 缓存合计（cached） | — | 缓存读取 + 缓存写入。事件契约中的 `cached_tokens` 即此合并值，**不是**纯读取 | `UsageSnapshot.cached_tokens`（[event.rs](../../../../crates/ava-server/src/session_run/event.rs#L24-L42)） |
| 提示侧总占用（context tokens） | prompt tokens | 未缓存输入 + 缓存读取 + 缓存写入，即真正占据上下文窗口的部分 | `Usage::context_tokens()` |
| 缓存命中率（cache hit rate） | 命中率 | `缓存读取 ÷ （未缓存输入 + 缓存读取 + 缓存写入）`，clamp 到 `[0,1]`。纯客户端派生，后端不计算、不下发 | 前端派生函数（待落地） |
| 无缓存活动 | — | 三桶均为 0 的情形。此时不显示命中率，禁止显示 `0%` | 展示面判定（待落地） |
| 防进位显示 | no-false-100 | 四舍五入得 100 但分子严格小于分母时，逐级提升精度（`99.5%` → `99.95%`）而非进位成 `100%` | 前端格式化函数（待落地） |
| 会话累计命中率 | 输入区口径 | 本会话内所有轮次三桶分别求和后再相除（按 token 加权，**不是**各轮命中率的算术平均） | 前端累计器（待落地） |
| 轮级命中率 | 单轮口径 | 单轮 `run_end` / `usage_updated` 快照内的三桶相除，不做跨轮累加 | 轮尾页脚（待落地） |
| 简洁档 / 详细档 | compact / detailed | 输入区 chip 的显示粒度偏好。简洁仅显示百分比；详细显示 token 总数 + 命中率并可点开明细。默认详细 | 设置 → 用量统计（待落地） |
| 明细弹层 | usage popover | 展示四项桶（未缓存输入 / 缓存读 / 缓存写 / 输出）与命中率的浮层，分会话级与轮级两个入口 | 待落地 |
| 前缀缓存 | prompt caching | 供应商侧对请求前段做内容哈希缓存、后续请求命中即折扣计费的机制。粒度由供应商决定（如 64-token 块），故命中率通常非 100% | 供应商能力，非 ava 实现 |

## 口径纪律

1. **分母永远含三桶**：只用 `input + cached` 在 OpenAI 兼容供应商上等价，但 Anthropic 路径会因遗漏 cache write 而高估命中率，故一律写全三桶。
2. **比率只派生不存储**：任何模块不得把命中率落盘或放进事件载荷，避免与三桶真值不同步。
3. **加权而非平均**：跨轮聚合必须先求和再相除，各轮比率的算术平均是错误口径。
4. **不显示即不显示**：无缓存活动时整块省略，不以 `0%` 兜底；跨会话恢复后的首个低命中轮次属正常现象，不做警示。
5. **仅 live 口径**：命中率依赖进程内 `step_end` 事件，transcript 未落三桶分项，故重启后打开的历史会话不显示命中率，也不以占位符示意。
