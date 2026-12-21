---
title: ADR-001：worktree 目录布局采用 .agents/worktrees（对齐 dsh）
description: 决定将 ava-worktree 的 .claude/worktrees 与 .claude/worktree-state 改为 .agents/worktrees 与 .agents/worktree-state，池内运行时写 .gitignore "*"，存量不自动迁移；对齐 dsh 设计并收敛品牌不一致。
keywords: ADR, worktree, .agents, 目录布局, dsh 对齐, 迁移
author: AI 助手
date: 2026-12-20
updated: 2026-12-20
status: accepted
category: decisions
---

# ADR-001：worktree 目录布局采用 .agents/worktrees（对齐 dsh）

## 状态

已采纳（accepted）。生效载体：`crates/ava-worktree/src/manager.rs`（目录常量 `.agents/worktrees` / `.agents/worktree-state`、池内 `.gitignore "*"`、旧 `.claude/*` 探测告警与 cleanup 扩展）、`git.rs`/`slug.rs`（注释）、`manager_tests.rs`；实现方案 [../solutions/worktree-agents-layout-and-host-publish-plan.md](../solutions/worktree-agents-layout-and-host-publish-plan.md) §2。

## 背景

- 现状事实：`manager.rs:16` `WORKTREES_DIR = ".claude/worktrees"`；`manager.rs:80` 状态目录 `<repo>/.claude/worktree-state`；`git.rs:35` 注明 worktree 永落主仓库该目录（防嵌套）；`slug.rs:3` slug 拼进目录与分支名。
- 命名来源：对齐 claude-code（[../design/ava-worktree-design.md](../../design/ava-worktree-design.md) §一）。但 ava 非 claude-code 生态，`.claude/` 属他产品命名空间；[../../report/ava-crates-code-review.md](../../report/ava-crates-code-review.md):139 已记录「与 ava 的 `.ava/` 约定不一致」。
- dsh 实测事实：dsh worktree 池为 `<checkout 根>/.agents/worktrees/<name>` 且池内写 `.gitignore "*"`（`deepseek-harness/packages/experimental/worktree/README.md:47`）；`.agents/` 是 dsh 的工作区级 agent 运行态命名空间。三仓对比见 [../../report/dsh-openworker-git-worktree-broker-comparison-20261220.md](../../report/dsh-openworker-git-worktree-broker-comparison-20261220.md)。
- ava 既有约定：`.ava/` 承载**随仓库共享的配置资产**（mcp.json/skills/workflows，project rules §4.4）；worktree 池是**运行态大对象**，二者语义不同。
- `ava/.gitignore` 无 worktree 相关条目，池内产物会污染 `git status`。

## 决策

- **D1**：`WORKTREES_DIR = ".agents/worktrees"`；状态目录 `".agents/worktree-state"`。落点纪律不变：canonical git root 解析、永落主仓库、防嵌套。
- **D2**：两目录由 manager 初始化时写池内 `.gitignore "*"`（对齐 dsh；不改用户仓库根 `.gitignore`，不要求用户仓库提交任何东西）。
- **D3**：存量 `.claude/*` **不自动迁移**：启动探测存在即 warn 日志；`cleanup_stale` 扩展扫描旧目录（仍只匹配临时 slug 模式）。分支命名、slug 校验、fail-closed、状态 JSON 机制均不变。

## 备选方案与否决理由

- **保留 `.claude/`**（claude-code 兼容面）：否决——ava 不在 claude-code 生态内，命名空间混淆，且 code review 已记录不一致在案。
- **迁入 `.ava/worktrees`**：否决——`.ava/` 的语义是可提交共享配置；worktree 池是运行态产物，混置破坏 `.ava/` 语义（且用户已明确选择对齐 dsh 的 `.agents/`）。
- **自动迁移（`git worktree move` + 状态 JSON 路径重写）**：否决——需处理 move 失败分支与 JSON 改写，收益仅保住 dev 期可弃存量；cleanup 兜底 + 告警已足够。

## 后果

- 正面：命名空间语义清晰（`.agents/` = agent 运行态），可直接对照复用 dsh 安全设计（checkout-safety、git-directory grant）；关闭 code review 遗留不一致；池内自隐藏，零配置不污染 `git status`。
- 负面：旧状态 JSON 的 `worktree_path` 失效（resume 场景走既有 fail-closed 失败路径）；三处文档需同步（design §101、subagent design:40、比较报告表）；`.agents/` 作为新约定需在项目规范补说明（后续）。
- 触发条件：引入 OS 级沙箱需重评目录授权（dsh grant 关联）时重审本决策。

## 验证方式

- `cargo test -p ava-worktree` 全绿；新增断言：init 后池内 `.gitignore "*"` 存在且 `git status --porcelain` 不含 `.agents/` 条目；预置旧 `.claude/worktrees` 触发告警日志；cleanup_stale 对旧目录临时 slug 的清理行为。
- 手动冒烟：enter/exit/resume 往返落新目录。
