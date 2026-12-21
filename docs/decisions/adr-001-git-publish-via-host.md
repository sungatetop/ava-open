---
title: ADR-001：git 远端发布走宿主受信层（agent 工具面零发布权限）
description: 决定 ava 的 git 远端发布由用户在宿主 UI 发起、ava-server 受信模块执行（凭据取自 secrets.json，固定 argv + CAS + 收据落盘）；v1 agent 工具面不提供任何发布工具，不引入 broker 授权面。
keywords: ADR, git 发布, 宿主, 信任边界, CAS, secrets, force-with-lease, ava-server
author: AI 助手
date: 2026-12-20
updated: 2026-12-20
status: accepted
category: decisions
---

# ADR-001：git 远端发布走宿主受信层（agent 工具面零发布权限）

## 状态

已采纳（accepted）。生效载体：`crates/ava-worktree/src/publish.rs`（新执行器，`tests/publish.rs` 集成测试）、`crates/ava-server/src/publish.rs`（受信模块）与 `routes/worktrees.rs`（`POST /v1/worktrees/publish`、`GET /v1/worktrees/publish/receipts`）、`ava-app/src/api/worktrees.ts` + `components/canvas/WorktreePublishPanel.tsx`（审查视图「发布」页签）。

## 背景

- ava 当前**无任何 git 发布面**：子代理隔离产物停留在 `worktree_path` 提示文本（[../ava-server/solutions/subagent-worktree-isolation-design.md](../ava-server/solutions/subagent-worktree-isolation-design.md)），团队协作 git 语义缺位（对比报告 P0-3）。
- 三仓对比实测（[../report/dsh-openworker-git-worktree-broker-comparison-20261220.md](../report/dsh-openworker-git-worktree-broker-comparison-20261220.md)）：dsh 发布走宿主（forge UI + 宿主 CLI 登录态，无 CAS/receipt）；openworker 发布走 git-broker（Grant 数据化授权 + CAS + durable receipt，但 Unix-only 且引入 Grant 管理面）。
- 凭据 custody 既有事实：用户分区 `secrets.json`（0600）由 ava-server 持有（project rules §4.3）；agent 工具面当前无凭据访问，密钥禁入非敏感配置（§4.6）。
- ava 是 Windows 优先的跨平台产品；openworker git-broker 的固定路径（/usr/bin/git）与 Unix-only 约束不可直接搬。

## 决策

- **D1**：发布是**用户发起的宿主动作**——ava-app UI（任务卡/团队卡 deliverable、worktree 审查视图）→ ava-server 受信路由执行。v1 agent 工具面**不注册任何发布工具**。
- **D2**：执行器分层——`ava-worktree::publish`（纯 git 子进程封装：固定 argv、pin 环境、收据结构；凭据仅作参数，crate 不读存储）+ `ava-server::publish`（受信模块：路径校验、secrets 解析 key `git:{host}`、收据落盘 `<repo>/.agents/worktree-state/publish/<op>.json`）。
- **D3**：远端固定为仓库自身 origin；请求体不得携带 URL/凭据/额外参数。argv = `git push --porcelain origin <branch>`；`expected_head` 一致时附 `--force-with-lease=...` 仅作 CAS 安全网；禁 `--force`、禁绕过 lease；推后 `ls-remote` 校验 observed head。
- **D4**：凭据注入边界——受信模块独占读取与注入（Zeroizing），stderr 不透传、日志脱敏；凭据永不进 agent 工具环境与 transcript。
- **D5**：跨平台同执行器，Windows/Linux 均须测试通过；不引入 Unix-only 约束。
- **D6**：失败语义——`Rejected` 落收据可重试；`Unknown`（超时/断连）必须落 Unknown 收据并要求人工核对远端后再重试（对齐 openworker「Unknown ≠ 可再推」）。v1 无 durable dispatch 队列。

## 备选方案与否决理由

- **openworker 式 agent-facing `publish_code` 工具（Grant + broker）**：否决——v1 信任面最小化；Grant 管理面（TTL/吊销/分支前缀）超出当前产品形态；ava 审批模型（确认面唯一到管家）天然支持人工触发。若未来团队协作需要成员自动发布，另立 ADR 引入有界请求 + 审批。
- **直接给 agent shell `git push` 能力**：否决——凭据必经 agent 环境（违反 §4.6），且误推/强推无收据可审计。
- **Tauri 壳（ava-app/src-tauri）执行 push**：否决——凭据 custody 已在 ava-server（secrets.json 单一权威），拆两处 custody 违反既有分层；壳保持薄壳（ava-app ADR-001 先例）。

## 后果

- 正面：闭环「worktree → 审查 → 发布」用户旅程；凭据单一 custody；CAS/收据/禁强推纪律继承 openworker 精华而不搬其运维复杂度；发布对 agent 不可见即不可滥用。
- 负面：多智能体长跑场景无自动发布（v1 接受人工节奏）；PR 创建留 v1.5；publish 执行器扩大 ava-worktree API 面（Outcome 类型成为 crate API）。
- 触发条件：团队 P0-3 落地需要成员级自动发布；或远端平台扩展（GitLab 等）时重审。

## 验证方式

- ava-worktree publish 集成测试（本地 bare remote，真实 git 子进程）：新分支推送成功且 observed head 一致；expected_head 不符 → `Rejected` 且远端 tip 未变；输出/错误文本不含凭据串；Unknown 路径落收据。
- ava-server 路由测试：无凭据返回明确错误；收据原子落盘。
- 手动冒烟（真实 GitHub 远端，遵循真实 API 规范）：UI 发布按钮 → push → 收据与远端 tip 核对。
- `cargo test -p ava-worktree -p ava-server` 全绿。
