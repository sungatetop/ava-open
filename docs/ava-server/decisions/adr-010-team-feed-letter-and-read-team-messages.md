---
title: ADR-010：团队运行摘要经信件回流管家 + 管家新增 read_team_messages 只读工具
description: 决定 agent_team 侧新增 ButlerFeed 摘要出口（启停/成员回合终态/交付宣告），经 butler::letter::deliver 回流管家会话，并为管家补充 read_team_messages 只读工具按需拉取团队消息流。
keywords: ADR, agent_team, butler, letter, read_team_messages, 团队摘要, 信件
author: AI 助手
date: 2026-12-19
status: review
category: decisions
---

# ADR-010：团队运行摘要经信件回流管家 + 管家新增 read_team_messages 只读工具

## 状态

提议（proposed）。落地载体：`ava-server/src/agent_team/feed.rs`（摘要出口）、
`ava-server/src/butler/team_feed.rs`（投递 sink）、`ava-server/src/butler/activation.rs`
（装配）、`ava-server/src/butler/tools/read_team_messages.rs`（只读工具）。

## 背景

- 管家（butler）对智能体团队的感知目前只有两条路：建团时刻的卡片宣告，以及
  `list_teams` 只读工具（[list_teams.rs](../../../crates/ava-server/src/butler/tools/list_teams.rs)，
  ADR-013 D1 阶段 A）。团队运行期间管家结构性失明：`agent_team` 模块对 butler
  零引用，成员回合完成、交付宣告、团队启停均不可见。
- 团队消息流已有用户侧通道：`GET /v1/agent-teams/{team_id}/messages`（前端），
  服务层 `AgentTeamService::messages`（[service.rs](../../../crates/ava-server/src/agent_team/service.rs)）
  由成员 transcript + 协调日志投影（[projection.rs](../../../crates/ava-server/src/agent_team/projection.rs)），
  但不在管家工具面内。
- 信件通道已收敛：五类系统信件统一经 `butler::letter::deliver` 投递
  （[letter.rs](../../../crates/ava-server/src/butler/letter.rs)）：空闲 → 启动 run 消费；
  运行中 → steering 步间插话，不灌满用户对话流。各信件源自带 kill switch 门禁
  （先例：[events.rs](../../../crates/ava-server/src/butler/events.rs) 结算信件）。

## 决策

### D1：团队运行摘要只推送「可监督事件」，其余按需拉取

`agent_team` 侧新增 `feed::ButlerFeed` 出口，仅回流四类事件：团队启动、团队运行
结束、成员回合终态（含末条产出摘要截断）、交付宣告。成员闲聊、工具噪声不转发；
任务板与共识流转不主动推送，由管家经 `list_teams` 按需查询（M2 再议自动推送）。

### D2：回流走既有信件通道，依赖方向 agent_team → butler 单向

- `agent_team::feed::ButlerFeed` 只持有 `FeedSink = Arc<dyn Fn(String) + Send + Sync>`：
  emit 一条已组装的信件文本，fire-and-forget，不等待、不感知 butler 会话。
- sink 由 butler 侧在座位装配期注入（`activation::activate` → `butler::team_feed::sink`），
  内部完成座位失效丢弃、kill switch 门禁、`letter::deliver` 投递；投递失败仅
  留痕不重试（对齐既有信件 M1 语义）。
- butler 未激活 / 测试环境 sink 未注入 → emit 静默丢弃，团队运行零负担。
- crate 内依赖方向：`agent_team`（发摘要）→ `butler::letter`（收投递）；反向依赖
  `butler/tools → agent_team::model` 既有存在（同 crate 模块互依，无循环 crate 依赖）。

### D3：管家新增 read_team_messages 只读工具

- 数据源与用户消息流完全同源：`AgentTeamService::messages(partition, active_ws, team_id)`
  （与 `GET /v1/agent-teams/{team_id}/messages` 同一投影函数，管家视角 = 用户视角）。
- 工作区解析对齐 `list_teams`（激活工作区）；schema：`team_id`（必填）、
  `limit`（缺省取尾部 40 条，上限 200）；返回按时间升序的文本行 + 结构化 details。
- 只读（ToolMetadata::low），缺团队即报错，不做跨工作区猜测。

### D4：摘要粒度与上限

- 成员回合摘要取该回合最后一条 final assistant 文本，按字符截断（防中文多字节
  截半），单行上限 160 字符；信件文本含团队名与成员名（`[团队摘要]` 前缀，
  与既有信件 `[worker 结算]` 等前缀约定一致）。
- 成员回合以分钟级间隔推进，事件频率天然稀疏，M1 不做时间窗合并；并发信件在
  butler 运行中本就经 steering 合并为同一次模型输入（letter.rs 既有行为）。

## 备选方案与否决理由

1. **管家轮询 `list_teams`（用户驱动或心跳时查）**：只解决「问的时候能看到」，
   不解决「发生时知道发生」；运行期失明依旧。否决。
2. **管家直连团队 WS 事件流**：LLM 工具面不接流式订阅，事件需落盘缓存 + 分页
   回放，复杂度远超收益；且 WS 为前端 UI 通道。否决。
3. **在 scheduler 内直接实现投递（kill switch / 信件组装全放 agent_team）**：
   agent_team 需感知 butler 会话 id、attention 状态，模块耦合过深；且座位切换
   时的失效语义会散落在 agent_team 内多处。否决——改为 sink 注入，butler 侧收口。
4. **转发全部任务板 / 共识流转事件**：任务流转密度高（CAS 修订频繁），信件灌水
   风险；且 `list_teams` 详情已含任务看板。否决（M2 视反馈再议）。

## 后果

- 正面：管家运行期可见团队进度（启停、成员回合、交付），可与既有台账/记忆联动
  汇报；消息流查询与用户完全同源，无两套语义。
- 负面：`activation::activate` 签名扩展（新增 `agent_teams` 参数，4 个调用点机械
  调整）；成员回合终态信件在高频并行团队下仍可能偏密（M1 接受，观察后调）。
- 触发条件：若并行团队 >3 支且回合节奏 <1 分钟，为 ButlerFeed 增加时间窗合并
  （参照 im_inbound 防抖）；若任务流转成为管家汇报刚需，再议 D1 的推送范围。

## 验证方式

- 单测：`feed.rs` 行组装/截断/sink 注入前后丢弃语义（独立 `*_tests.rs`）；
  `tools_tests.rs` 补 `read_team_messages` 用例（未知团队报错 / 空消息流）。
- `cargo test -p ava-server` + `cargo clippy -p ava-server`。
- 手动冒烟：建团运行一轮，观察 butler 会话收到 `[团队摘要]` 信件并可用
  `read_team_messages` 拉取消息流；kill switch 开启时信件被抑制。
