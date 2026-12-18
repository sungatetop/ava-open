---
title: ADR-017：预览窗新增用户钉住（pin）并让空闲/回合计时可由环境变量覆盖
description: 决定在 cua-preview 订阅生命周期上新增 pinned 状态与 cua_preview_pinned 事件、/pin 端点，钉住期间豁免空闲超时、回合结束倒计时与 LRU 驱逐；同时把空闲 60s / 回合结束 10s 改为可经 AVA_PREVIEW_IDLE_SECS、AVA_PREVIEW_LINGER_SECS 覆盖。
keywords: ADR, CUA, cua-preview, pin, 钉住, 预览生命周期, 超时配置
author: AI 助手
date: 2026-12-18
updated: 2026-12-18
status: accepted
category: decisions
---

# ADR-017：预览窗新增用户钉住（pin）并让计时可配

## 状态

已采纳（accepted）。生效范围：`ava-server`（`cua_preview` 生命周期与 `/v1/computer-use/previews/{window_key}/pin` 端点）、`ava-app`（`cua-preview` 窗口标题栏固定按钮与标题悬浮提示、`cuaPreviewStore` 与事件转发）。

本文**补充** [ADR-015](adr-015-cua-preview-app-cast-alignment.md) 的 D5/D6/D12 生命周期约束，不推翻其中任何一条：空闲超时、回合结束倒计时、LRU 驱逐的默认语义保持不变，仅新增「用户显式钉住」这一豁免来源，并把两个计时值从硬编码改为可配。

## 背景

- [ADR-015](adr-015-cua-preview-app-cast-alignment.md) 的计时默认值写死在代码中（空闲 60s、回合结束 10s，见 `crates/ava-server/src/cua_preview.rs` 的 `PreviewTimings::default`）。用户实测反馈「空闲 30–35s 就被自动隐藏」，与 60s 默认值不符，说明默认值本身需要可观测、可调整，否则无法判断是配置问题还是实现偏差。
- 预览窗当前只有「关闭」一种主动退出方式：关闭后本会话不再自动打开（记忆性 dismiss），用户若想边看边操作长任务，只能反复重新触发截图。缺少「先钉住、任务跑完再看」的中间态。
- `PreviewEntry` 已有 `last_access` / `countdown_deadline` 两个计时字段，`tick()` / `on_turn_end()` / `lru_victim()` 三处判定都读它们，添加豁免点的改动面可控。

## 决策

### D1：pinned 是订阅条目上的独立状态位，与计时字段并列

`PreviewEntry` 增加 `pinned: bool`，默认 `false`；`cua_preview_started` 初始化时同样为 `false`。`pinned` 不参与 `seq`（访问次序）、不改变 `last_access` 语义。

### D2：钉住豁免三类自动关闭，且只豁免这三类

- `expiry_reason(...)` 在函数入口 `if pinned { return None; }` —— 空闲超时与回合结束倒计时同时失效；
- `on_turn_end()` 对 `pinned` 条目 `continue`，不写 `countdown_deadline`；
- `lru_victim(...)` 只在 `!pinned` 的条目中挑最旧 —— 并发上限 3 时钉住的窗口不会被新窗口挤掉（此时可能出现「3 个已钉住 + 新窗口无位可入」的情况，新窗口不注册、不预览，属可接受退化）。

窗口被销毁、易主、用户点击关闭仍会停止捕获：`pinned` 不是「永不关闭」的总开关。

### D3：取消钉住重新起算，不继承旧计时

`set_pinned(key, false)` 时置 `last_access = now`、`countdown_deadline = None`，让条目回到「刚被访问」的状态重新计时；避免 unpin 瞬间立刻到期。

### D4：状态变更只走事件，不改快照接口

新增事件 `cua_preview_pinned { windowKey, pinned }`，由 `set_pinned` 在**状态真正跃迁**时广播（同值调用不广播，避免前端无意义重渲染）。前端 `cuaPreviewStore` 在收到该事件时替换条目；`setPinned` action 只发 HTTP 请求，不做乐观更新——单一数据源仍是服务端事件。

### D5：钉住入口是 `POST /v1/computer-use/previews/{window_key}/pin`

body `{"pinned": bool}`，缺失或非布尔返回 400，未知 `window_key` 返回 `{"ok": true}`（幂等：对不存在/已结束的预览设置钉住不报错）。不用 DELETE/查询参数表达布尔，避免与既有 `DELETE /{window_key}`（dismiss）语义混淆。

### D6：两个计时值经环境变量覆盖，未设置/非法/0 回落默认

`PreviewTimings::from_env()` 读 `AVA_PREVIEW_IDLE_SECS`、`AVA_PREVIEW_LINGER_SECS`（秒），缺失、解析失败或 `0` 一律回落 60s / 10s。生产不设置即维持 ADR-015 默认值；开发与冒烟可用短值（如 `AVA_PREVIEW_IDLE_SECS=8`）验证到期行为，无需改代码。

## 备选方案与否决理由

- **备选 A：钉住只在服务端内存生效，前端用本地 state 记住按钮态。** 否决：两处状态会漂移（重开预览窗、断线重连后前端按钮态与服务端一致无法保证），且 `cua_preview_pinned` 事件复用既有广播通道成本极低。
- **备选 B：把空闲/回合结束计时做成前端设置项（写 `computer-use-settings.json`）。** 否决：这是「调参排查」需求而非用户功能，加一个持久化配置项会扩大设置页与分区配置的一致性负担；环境变量覆盖已能满足开发与冒烟。
- **备选 C：钉住后连窗口销毁/易主也不停止捕获。** 否决：窗口句柄失效后继续 PrintWindow 只会产出失败帧并刷 `cua_preview_failed`，与 ADR-015 的失败态去重设计冲突。
- **备选 D：用 PATCH `/{window_key}` 带 body 同时表达 dismiss 与 pin。** 否决：与既有 `DELETE /{window_key}` 并存会让「关闭」有两条路径，语义重复。

## 后果

- 正面：长任务期间可固定窗口观察；计时值可观测可调，便于区分「配置问题」与「实现偏差」；事件/端点为纯增量，不影响既有客户端。
- 负面：`pinned` 引入了「驱逐失败」分支（3 个已钉住时新窗口不预览），需要在 UI 上可理解（表现为无预览窗出现，而非报错）；`PreviewEntry` 的自动关闭判定由两处（tick / on_turn_end）+ 一处驱逐（lru）扩展到都要读 `pinned`，后续新增生命周期规则必须同步这三处。
- 待办：无。（原「标题栏去掉原生 `title` 后无替代提示」已解决：标题改用 `components/common/Tooltip` 悬浮展示完整窗口名，避免回归 lint 规则 `ava-style/no-native-title`；见 `CuaPreviewWindow.tsx` 的 `PreviewCard`。）
- 触发重审：若引入「每会话预览数 > 3」或「钉住队列持久化跨会话」，D2 的豁免与 LRU 交互需重新设计。

## 验证方式

- 单元测试（`crates/ava-server/src/cua_preview_tests.rs`）：`expiry_reason_matrix` 覆盖 `pinned=true` 时恒为 `None`；`pinned_entry_survives_idle_and_turn_end` 断言钉住条目在空闲超时 + `on_turn_end` + linger 后仍在册且无到期事件、unpin 后重新计时；`pinned_entry_is_not_lru_victim` 断言钉住条目不被选为驱逐对象。命令：`cargo test -p ava-server cua_preview`（19 passed）。
- 端点验证：`POST /v1/computer-use/previews/{key}/pin` 布尔 200、非布尔 400、未知路径 404（实测通过）。
- 环境变量验证（真实边车，非单测注入）：以 `AVA_PREVIEW_IDLE_SECS=8` / `AVA_PREVIEW_LINGER_SECS=8` 启动 `dev.ps1`，用真实模型触发 `computer` 截图（`app_id=notepad`）产生预览；`/ws/events` 收到 `cua_preview_started` 后约 8.6s 收到 `cua_preview_stopped{reason:"idle"}` —— 证明 D6 的环境覆盖生效且默认 60s 未被使用。
- 钉住生命周期验证（真实 Tauri 独立预览窗 `cua-preview` + 真实边车）：`pin=true` 后等待 14s（> 8s 空闲阈值）无 `cua_preview_stopped`、帧持续递增（`seq` 0→18），并收到 `cua_preview_pinned{pinned:true}`；`pin=false` 后 8.4s 收到 `cua_preview_stopped{reason:"idle"}` 与 `cua_preview_pinned{pinned:false}` —— 覆盖 D2（豁免）与 D3（unpin 重新起算）。桌面截图确认预览窗在置顶位置渲染出「标题 + 固定 + 关闭」卡片。
- UI 验证（浏览器 `http://localhost:1234/?window=cua-preview` 模拟）：固定按钮 `aria-label` 在「固定预览 / 取消固定预览」间切换、`aria-pressed` 与强调色同步翻转，二次点击回到初始态（实测通过）。
