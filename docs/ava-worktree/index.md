---
title: ava-worktree 文档入口
description: ava-worktree crate 的文档导航：目录布局、宿主发布、git 子进程 pin 等设计与决策索引。
keywords: ava-worktree, worktree, 文档索引, 目录导航
author: AI 助手
date: 2026-12-20
status: done
---

# ava-worktree 文档入口

crate 定位：git worktree 核心能力（自足叶子 crate）：会话/子代理 worktree 生命周期、slug 校验、fail-closed 变更检测、git 子进程 pin、发布执行器。

## 目录

```
ava/docs/ava-worktree/
├── index.md       # 本文件
├── solutions/     # 实现方案
└── decisions/     # ADR
```

## 阅读顺序

1. [solutions/worktree-agents-layout-and-host-publish-plan.md](solutions/worktree-agents-layout-and-host-publish-plan.md) —— 优化方案总纲（.agents 布局 / 宿主发布 / git pin）
2. [decisions/adr-001-worktree-agents-layout.md](decisions/adr-001-worktree-agents-layout.md) —— 目录布局决策
3. 背景对比（三仓 worktree/broker 逐维对比）：[../report/dsh-openworker-git-worktree-broker-comparison-20261220.md](../report/dsh-openworker-git-worktree-broker-comparison-20261220.md)
4. 发布信任边界决策（跨 crate）：[../decisions/adr-001-git-publish-via-host.md](../decisions/adr-001-git-publish-via-host.md)

## 维护约定

- 本 crate 文档按六分类组织；新增文档先归类再落盘，并回填本索引。
- 历史基础设计在平台级夹：[../design/ava-worktree-design.md](../design/ava-worktree-design.md)（布局决策以本目录 ADR 为准，冲突时以 ADR 优先）。
