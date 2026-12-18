---
title: ADR-016：提示缓存命中率由前端派生，并拆开事件契约的 cache_read/cache_write 后四面展示
description: 决定 ava-app 复刻 deepseek-harness 的缓存命中呈现设计——后端不下发比率、只拆出 cache_read_tokens/cache_write_tokens 三桶，命中率由前端按 read/(input+read+write) 派生；在输入区 chip（会话累计）、轮尾页脚（轮级）、轨迹面板与上下文 pill tooltip 四处展示，0 位小数且防进位，默认详细档并在用量统计页提供简洁/详细开关。
keywords: ADR, prompt cache, 缓存命中率, cache_read, cache_write, 用量展示, deepseek-harness
author: AI 助手
date: 2026-12-18
status: accepted
category: decisions
---

# ADR-016：提示缓存命中率由前端派生，并拆开事件契约的 cache_read/cache_write 后四面展示

## 状态

已采纳（accepted）。D1–D6 已全部落地：事件契约拆分读写分项（`UsageSnapshot`）、前端 `TokenUsage` 镜像与 `utils/tokenUsage.ts` 派生/格式化、会话累计器（`step_end` 逐桶累加 → `sessionUsage`）、四个展示面（输入区 chip、轮尾页脚、轨迹面板步级明细、上下文 pill tooltip）、简洁/详细偏好（`hooks/useUsageDisplay.ts` + 设置 → 用量统计）。生效范围：`ava/crates/ava-server/src/session_run/event.rs`（事件载荷）、`ava/ava-app/src/types/engine.ts` 与 `types/chat.ts`（TS 镜像）、`ava-app/src/store/`（累计器）、输入区 / 轮尾 / 轨迹面板 / 上下文 pill 四个展示面、设置「用量统计」页的显示偏好。术语口径见 [提示缓存计量术语表](../references/glossary-prompt-cache.md)。

## 背景

- ava 后端已有与 deepseek-harness 等价的四桶语义：[types.rs:235-251](../../../../crates/ava-providers/src/types.rs#L235-L251) 中 `input_tokens` 是**已扣除缓存的**新鲜输入，另有 `cache_read` / `cache_write`，且 `context_tokens() = input + cache_read + cache_write`。
- 但事件载荷把它们压成一个合并字段：[event.rs:24-42](../../../../crates/ava-server/src/session_run/event.rs#L24-L42) 的 `UsageSnapshot` 只有 `cached_tokens`（注释原文「合并 cache read/write」），由 `From<&Usage>` 单一入口供 `step_end` / `usage_updated` / run 内累计三处消费。
- 前端因此拿不到读写分项：[engine.ts:112-118](../../../../ava-app/src/types/engine.ts#L112-L118)、[chat.ts:90-94](../../../../ava-app/src/types/chat.ts#L90-L94) 的 usage 均只有 `input_tokens` / `output_tokens` / `cached_tokens` / `cost_usd`。
- 现有唯一展示点是轨迹详情面板的计时 tab，且该 tab 只对工具行渲染（[TrajectoryDetailPanel.tsx:28-41](../../../../ava-app/src/components/trajectory/TrajectoryDetailPanel.tsx#L28-L41)），渲染形式为绝对值「输入（缓存 N）」（同文件 L183-206）。assistant 行无该 tab，普通用户在聊天区看不到任何缓存信息，全仓也没有命中率计算。
- 输入区已有一个同构的百分比 chip 可作参照：[ContextUsageButton.tsx:53](../../../../ava-app/src/components/chat/input/ContextUsageButton.tsx#L53) 渲染 `{used_percent}%`，复用 `.input-tool-btn` 样式、窄屏分档隐藏（[useCompactMode.ts:16](../../../../ava-app/src/hooks/useCompactMode.ts#L16) 阈值 420/540/660）。
- 数据源语义已核实：`usage_updated` 的 usage 是 **run 内累计**（[sink_tests.rs:218](../../../../crates/ava-server/src/session_run/sink_tests.rs#L218)），输入区若要做会话级累计必须在前端累加；`contextUsage` 另有独立快照来源（`context_usage`），与 usage 不同源。
- 对标对象的既有结论（deepseek-harness）：命中率**不在数据模型里**，由客户端派生 `cacheRead ÷ (uncachedInput + cacheRead + cacheWrite)` 并 clamp ≤1（`packages/llm/token-meter/src/projection.ts:15-20`、`packages/experimental/client-ui-stats/src/client/stats-usage.ts:63-69`）；三个展示面分别承担常驻、轮级、统计职能（`StatsPills.tsx:108-120`、`TurnUsagePanel.tsx:34-36,50-104`、`StatsTable.tsx:675-681,816-862`）；格式化有防进位守卫，`99.95%` 永不显示为 `100%`（`token-format.ts:9-78`），且有测试锁定（`tests/chat-stats.client.spec.tsx:364`）。

## 决策

### D1：事件契约拆出 cache_read_tokens / cache_write_tokens，保留 cached_tokens

`UsageSnapshot` 新增 `cache_read_tokens` 与 `cache_write_tokens`，`cached_tokens` 继续保留为两者之和，语义不变（不改成纯 read）。`step_end` / `usage_updated` / `run_end` 三处同构下发，TS 侧 `engine.ts` 与 `chat.ts` 镜像同步补齐。

### D2：命中率一律前端派生，后端不下发比率

后端只提供三桶绝对值。派生公式固定为 `cache_read ÷ (input + cache_read + cache_write)`，结果 clamp 到 `[0, 1]`；分母为 0 时视为「无缓存活动」，不显示百分比（而非显示 0%）。禁止在各展示面各自写一套除法。

### D3：四个展示面，各有明确职责

- 输入区 chip（常驻）：**本会话累计**命中率，紧邻 `ContextUsageButton`，复用 `.input-tool-btn` 与窄屏分档隐藏。
- 轮尾页脚（轮级）：在该轮既有「已完成，用时」之后追加该轮 token 与命中率，数据直接取该轮 `run_end` / `usage_updated` 的累计快照，不做跨轮累加。
- 轨迹面板：在既有「（缓存 N）」旁补百分比，保持工具行 timing tab 的位置不变。
- 上下文 pill tooltip：在现有上下文占用文案后追加一行命中率，不新增控件、不占宽度。

### D4：精度统一 0 位小数并防进位

显示形如 `92%`。当四舍五入结果为 100 但分子严格小于分母时，逐级提升精度（`99.5%` → `99.95%`），禁止出现「部分命中显示成 100%」。token 数用 K/M 缩写（如 `12.3k`），需要精确值时用千分位。

### D5：默认「详细」档，开关落在设置「用量统计」页

详细档：输入区 chip 显示 `12.3k tok·缓存命中 92%`，可点开明细弹层。简洁档：chip 只显示 `缓存 92%`。偏好持久化于现有设置存储，开关位置为「设置 → 用量统计」页顶部。轮尾页脚与轨迹面板不受该开关影响。

### D6：明细弹层双入口，会话级与轮级分工

输入区 chip 点开 = **本会话累计**明细（未缓存输入 / 缓存读 / 缓存写 / 输出 四项 + 累计命中率）；轮尾页脚点开 = **该轮**明细（同四项结构）。两个弹层共用同一套四项渲染与格式化，不合并成一个入口。

### D7：不引入低命中警示色，不展示货币折扣

命中率恒定使用常规文本色，`<50%` 不着色、不提示（进程重启或会话恢复后首轮低命中属正常）。不新增缓存单价字段、不计算「省了多少钱」——ava 现有模型编辑面没有 cache 单价（[ModelEditModal.tsx:370-376](../../../../ava-app/src/components/settings/model/ModelEditModal.tsx#L370-L376)），成本仅以既有的 `cost_usd` 呈现。

### D8：仅覆盖 live 会话，历史回读无数据即隐藏

本次不扩展 transcript 落盘（`result` item 只保留既有 `context_usage` 三元组，不落三桶分项）。命中率只在进程内产生过 `step_end` 的会话中显示：新建会话在首轮结束前不渲染 chip，重启后打开的历史会话既不显示 chip 也不显示轮尾命中率，**不得以 0% 或占位符兜底**。文案不做「本次运行」标注。

本次交付范围为「事件契约拆字段 + 前端四处展示面 + 简洁/详细开关」，不包含 transcript schema 变更。

## 备选方案与否决理由

- **不改后端，直接用 `input + cached` 作分母**：数学上当前是准确的（`cached` 已含 write），但一旦要展示读写分项就无数据可用；且合并字段让「写多读少」的轮次无法解释。否决。
- **把 `cached_tokens` 语义改为纯 cache read，另加 cache_write_tokens**：语义最干净，但要同步改 Rust 转换入口、TS 类型、transcript 回放与既有快照断言（`event_tests.rs` 多处 `cached_tokens` 字面量），变更面与回归风险显著大于收益。否决。
- **输入区 chip 显示最近一轮命中率**：零聚合、实现最省，但数值每轮跳变，且轮中与轮尾会不一致；与 dsh 的会话级口径不符。否决。
- **chip 分母取 `contextUsage.used_tokens`（当前上下文窗口）**：分子分母不同源，「当前窗口里多少已缓存」在压缩后与压缩前不可比，数学上不成立。否决。
- **各轮命中率取算术平均**：短轮与长轮等权，系统性地高估或低估真实节省；正确做法是按 token 加权（即三桶求和后相除）。否决。
- **只显示绝对值不做除法**：用户需自行心算才知是否值得开启缓存，违背对标对象的可用性结论。否决。
- **扩展 transcript 落盘三桶以覆盖历史会话**：能一次性补齐旧会话，但属于 transcript schema 变更（`result` item 新增字段 + 旧数据缺失语义 + 回放测试），与本次「四处展示面」交付耦合过紧，且单次变更会明显超过 800 行评审阈值。否决，作为独立提案另行评审（见后果中的触发条件）。

## 后果

- 正面：缓存收益从「调试面可见」变为「日常可见」，用户能判断前缀缓存是否生效；三桶分项让读写型供应商的行为可解释；派生逻辑单点实现，四个展示面共享同一函数与同一格式化，不会再出现口径漂移。
- 负面：事件契约新增两个字段，需同步 Rust 载荷、TS 镜像与快照断言，`cached_tokens` 与两分项之间存在「和 ≠ 分项」的漂移风险，需由测试锁定；会话级累计器是内存态，重启后历史会话完全没有缓存信息（D8 的已知代价）；输入区多一个 chip，窄屏 420px 以下会被分档隐藏。
- 触发条件：若将来要展示「缓存省了多少钱」（需要模型 cache 单价字段）、要按供应商区分读写计费权重，或用户明确要求旧会话也能看到命中率（需扩展 transcript 落三桶），需重新审视 D7、D1 与 D8。

## 验证方式

- Rust：`cargo test -p ava-server session_run` 断言 `UsageSnapshot` 序列化含 `cache_read_tokens`/`cache_write_tokens`，且 `cached_tokens == cache_read_tokens + cache_write_tokens`；`cargo test -p ava-providers` 覆盖 OpenAI 与 Anthropic 两条解析路径的读写分项。
- 前端单测：格式化函数对 `9995/10000` 输出非 `100%`（防进位）、对分母为零返回不渲染；累计器 reducer 对多轮 `step_end` 的三桶求和与按 token 加权命中率。
- 端到端（真实 API，不使用模拟数据）：`ava\dev.ps1` 拉起边车，用 local 供应商连发两轮对话，检查输入区 chip 出现且数值随第二轮上升、轮尾页脚数值与该轮 `run_end` 快照一致、轨迹面板百分比与 `（缓存 N）` 同源、tooltip 追加行可见。
- 检查清单：全仓 grep 确认除法只存在于单一派生函数；四个展示面均无自行 `toFixed` 的四舍五入；重启后打开历史会话，chip 与轮尾命中率均不出现（且不出现 `0%`）。
