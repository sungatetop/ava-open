---
title: ADR-019：AI 审核器退为「弹卡建议器」，失败不再逐动作转人工
description: reviewer 从审批主路径移出，只在确定要弹卡时运行并给出建议默认项；调用失败/超时/输出无法解析时卡片照常弹出、标注未完成审核，超时从 30s 降到 5s。
keywords: ADR, AI 审核, reviewer, 审批降级, fail-closed, 30s 超时, 建议默认项
author: AI 助手
date: 2026-12-18
status: superseded
category: decisions
superseded-by: ../../ava-server/decisions/adr-020-auto-review-gatekeeper.md
---

# ADR-019：AI 审核器退为「弹卡建议器」

## 状态

提议（proposed）。**实现进度：D1–D5 已全部落地**（`suggest` 字段、5s 超时、`AI 审核未完成：` 前缀、不再放行/阻断），
单测覆盖 Approve/Deny/Escalate 三路；真实冒烟（关供应商 → ≤5s 弹卡）待网关连通性恢复后回归，通过即转 `accepted`。
**已被 [ADR-020](../../ava-server/decisions/adr-020-auto-review-gatekeeper.md) 替代（2026-12-20）**：
建议式审核不参与弹卡决策，「减少审批请求频率」的初衷落空，AI 审核恢复为授权闸门（allow 自动放行、deny 弹卡建议拒绝）。
本 ADR 保留作为历史记录，5s 超时与「AI 审核未完成：」降级文案由 ADR-020 继续沿用。
生效范围：`Auto` 档下电脑操作类调用的 AI 审核行为；落地载体
`crates/ava-server/src/approval/reviewer.rs` 与 `crates/ava-server/src/bridges/approval.rs`。
与 [ADR-018](adr-018-app-level-trust-for-computer-ops.md) 配套：应用级托管消除大部分卡片，本决策决定剩下的卡片怎么弹。

## 背景

1. **审核器在主路径上，且三路失败一律转人工。** `ApprovalBridge::review_candidate` 仅在 `Auto` 档 + `Exec|External`
   时运行（`bridges/approval.rs:215-222`），而电脑操作工具恒为 `high → External`，因此**每次点击都串行过一次审核**。
   解析失败返回 `Escalate{"审核输出无法解析，转人工确认"}`、调用失败返回 `Escalate{"审核调用失败…"}`、
   超时返回 `Escalate{"审核超时（…ms），转人工"}`（`reviewer.rs:473-495`），三条路径都落到人工卡
   （`bridges/approval.rs:286-303`）。
2. **默认超时 30 秒。** `ReviewerConfig` 默认 `30_000ms`（`reviewer.rs:141-152`），超时前用户看不到卡片，
   超时后仍要看卡片——最坏情况是「等 30 秒再被打断」。
3. **审核结论会直接改变判定。** `ReviewDecision::Approve` 直接放行、`Deny` 直接阻断
   （`bridges/approval.rs:287-298`），即模型安全边界部分交给了一个会解析失败的语言模型。
4. **对照参考（deepseek harness）：** auto-review 的 low 风险必须放行（`experimental/auto-review/src/index.ts:61-77`）；
   失败/超时/解析失败是 **fail-closed 直接拒绝并报 `AUTO_REVIEW_FAILED`**（`index.ts:726-733`），
   **不产生人工卡**；且其 reviewer 本身就插在 `tools/pre-execute` 的默认 `allow` 之上，没有「每次调用都过审」的形态。

## 决策

### D1 退出审批主路径

reviewer 只在「**已确定要弹卡**」之后运行——即应用未授权(D1)、会话能力未授予(D5/D6)、或规则强制 `Ask` 的情况。
已授权应用与已授予能力的调用完全不触发 reviewer，不承担其延迟。

### D2 不再自动放行或拒绝

`ReviewDecision::Approve` / `Deny` **不再改变**判定结果：两者统一降级为卡片上的「建议默认项 + 理由」，
由用户在卡片上做唯一决定。审批的安全边界回到「用户显式授权」，不再外包给审核输出。

### D3 失败降级为「卡片照弹」

调用失败、超时、输出无法解析时：卡片照常弹出，`reason` 前缀标注 `AI 审核未完成：<原因>`，`suggest` 字段留空
（不隐式放行、也不隐式拒绝）。原「转人工确认」表述随 D1 自然消失——因为此时本来就已确定要弹卡。

### D4 超时从 30s 降到 5s

`ReviewerConfig` 默认超时改为 `5_000ms`。审核发生在弹卡之前，用户等待上限必须是人可接受量级；
5 秒内拿不到结论就走 D3，不再让用户为审核器等 30 秒。

### D5 开关维持

`AVA_APPROVAL_REVIEWER=off` 与 `app-settings.json` 的 `permission.reviewer` 配置继续有效（`reviewer.rs:131-193`），
关闭后卡片直接弹出、无建议默认项。

## 备选方案与否决理由

1. **彻底删除 reviewer**：否决。它仍有一个真实价值——在弹卡时用一句话说明「这次操作看起来要做什么」并推荐默认项，
   对 `unknown` 目标与键鼠接管这类判断成本高的卡片尤其有用；删除等于把判断成本全留给用户。
2. **保留自动放行（现状）**：否决。与 ADR-018 的 D5/D6 直接冲突——键鼠接管与 unknown 托管正是需要用户显式确认的动作，
   若审核器可以 `Approve` 绕过卡片，等于高危例外形同虚设。
3. **保持 30s 超时**：否决。超时越长体验越差且不会更准；DSH 甚至不设内置超时（只跟随 signal），
   说明长等待不是正确性来源。5s 是「留出合理推理时间」与「不阻塞用户」的折中，可按配置覆盖。
4. **失败即拒绝（对齐 DSH 的 fail-closed）**：否决。DSH 的 fail-closed 建在默认放行的管道上，拒绝是安全的保守侧；
   Ava 这里卡片本就要弹，再拒绝等于用审核器的可用性决定任务能否进行，与「不阻断执行」的目标相反。

## 后果

- **正面**：已授权路径零审核延迟；用户等待上限从 30s 降到 5s；模型解析质量不再决定操作能否进行；
  审核结论以「建议」形态出现，用户仍保留全部控制权。
- **负面**：原先被审核器自动放行的调用现在会弹卡——但经 ADR-018 过滤后这类调用只剩未授权应用、`unknown` 目标与键鼠接管，
  正是需要人确认的三类；审核结果不再是安全边界，安全责任回到授权模型。
- **触发重审的条件**：若冒烟显示未授权场景卡片仍过多（说明应用识别覆盖率不足，应去补 D2 的反查），
  或用户明确要求「低风险自动放行」（届时需先补沙箱/白名单边界，再以新 ADR 引入）。

## 验证方式

1. **单测（`reviewer_tests.rs` / `bridges/approval_tests.rs` 兄弟文件）**：
   - `Approve` 结论不再跳过 `emit`（应弹出卡片并携带 `suggest=approve`）；
   - `Deny` 结论不再直接阻断（应弹出卡片并携带 `suggest=deny`）；
   - 超时 5s 分支返回 `Escalate{...}` 且事件 `reason` 含「AI 审核未完成」；
   - 已授权应用路径不调用 reviewer（可用计数器桩断言调用次数为 0）。
2. **真实冒烟**：断开供应商（或设 `permission.reviewer` 指向不可达端点）后连续触发电脑操作，
   卡片应在 ≤5s 内出现且标注「AI 审核未完成」，选「本会话允许此应用」后不再出现卡片。
