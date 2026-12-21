---
title: 子代理 worktree 隔离落地设计（P2-2）
description: 子代理 isolation="worktree" 时经 ava-worktree 建树并切换子 run cwd，结果按变更检测回填 worktree_path 或自动清理。
keywords: subagent, worktree, isolation, ava-worktree, 隔离, ava
author: AI 助手
date: 2026-10-06
status: draft
category: design
---

# 子代理 worktree 隔离落地设计（P2-2）

> 上游计划：`docs/plan/subagent-optimization-plan.md` P2-2（问题清单 P3）；
> 基础设计：`docs/design/ava-worktree-design.md`、`docs/solutions/ava-m9-subagent-design.md`。

## 1. 背景与现状

worktree 隔离的**基础设施全部就位**，仅缺子代理链路执行点：

| 组件 | 现状 | 位置 |
| --- | --- | --- |
| `SubAgentOptions.isolation: Option<String>` | 字段已存在（"none"/"worktree" 预留），workflow adapter 已透传 `params.isolation` | `ava-agents/src/host.rs` L46-48；`ava-server/src/workflow/adapter.rs` L141-155 |
| `SubAgentResult.worktree_path` | 字段已存在，**恒 None** | `ava-agents/src/host.rs` L99-101；`ava-server/src/subagent/host.rs` 结果构造 |
| `WorktreeManager::create_for_agent(agent_id)` | 已实现：`agent-{id}` slug、目录复用、baseline commit 记录 | `ava-worktree/src/manager.rs` L189-237 |
| `cleanup_stale` | 已实现：只清 `agent-*` **无变更**的 worktree | `ava-worktree/src/manager.rs` L262-331 |
| `remove(session, discard)` | fail-closed 变更检测（有未提交文件/新提交拒绝删除） | `ava-worktree/src/manager.rs` |
| 子 run cwd 注入点 | `run_inner` 经 `assemble_subagent(&self.deps, &self.workspace_path, ...)` 传入 | `ava-server/src/subagent/host.rs` L244 |

## 2. 目标与非目标

### 目标

1. `isolation: "worktree"` 时子 run 的 cwd / environment 分节 / 文件操作全部落在独立 worktree。
2. 结果语义：有变更 → 保留并回填 `worktree_path`，输出附合并提示；无变更 → 自动清理。
3. 隔离请求显式失败优先于静默降级（违背用户意图的静默降级会造成并行写冲突）。

### 非目标

- 不做 worktree 合并/PR 自动化（主智能体按提示自行处理）。
- 不改 `WorktreeManager` 的存储约定（`.agents/worktrees` / `.agents/worktree-state`，见基础设计；2026-12-20 由 `.claude/*` 迁入，ADR-001）。
- 不给 Teammate 常驻实例做 worktree（常驻协作切树语义不明，仅 SpawnAgent 单次委派适用）。

## 3. 设计决策

### 3.1 生效优先级：`opts.isolation` > `def.isolation` > 不隔离

对齐有效模型的解析链（`opts.model > def.model > 宿主默认`）。`AgentDefinition.isolation` 已由 catalog 加载（计划确认字段存在）；`.ava/agents/*.md` 的自定义 explore/worker 可声明 `isolation: worktree` 使该类型默认建树。

### 3.2 WorktreeManager 注入与失败语义

- `AssemblyDeps` 增加 `worktree_manager: Option<Arc<WorktreeManager>>`（生产装配点从 `WorktreeManager::new(workspace 根)` 构造；`None` = 工作区非 git 仓库或装配未启用）。
- **硬失败**：请求 worktree 但 manager 为 `None` → `Err("worktree isolation requested but workspace is not a git repository (or manager not configured)")`。与 catalog 未知类型硬失败同一哲学：显式意图不被静默吞掉。
- 非请求路径（isolation 为 None/none）零影响。

### 3.3 执行时序（run_inner 内，共 4 步）

```
步骤 3（agent_id 生成后）与步骤 4（子装配前）之间插入：
  3.5a isolation 判定（opts > def）
  3.5b 建树：manager.create_for_agent(&agent_id).await?  → WorktreeSession
  4'    子装配 cwd 切换：assemble_subagent(&self.deps, &session.worktree_path, ...)
        （仅 workspace_path 参数换为 worktree 根；sidechain store_dir / 审批 / 进度
         / catalog 分派全部不变——它们挂在主会话项目目录，与 cwd 解耦）
  8'    结果语义（§3.4）
```

- **cwd 切换的最小面**：`assemble_subagent` 内部由 workspace_path 派生的 todo 隔离、environment 分节（workspace 根）、工具 cwd 自然跟随，无需逐工具改路径；实现时核对 `assemble.rs` 中 workspace_path 的全部消费点并补注释。
- sidechain transcript 路径不变（`<data_dir>/projects/<主目录指纹>/subagents/`）——子代理对话记录仍归主会话管，P1-4 GC 不受影响。

### 3.4 结果语义：变更检测三分支

子 run 结束后（步骤 8'）：

| 检测结果 | 处理 | 返回给主智能体 |
| --- | --- | --- |
| **有变更**（worktree 内 git status 非空，或 `head_sha != baseline`） | 保留 worktree（不删，交给 `cleanup_stale` 兜底或主智能体显式处理）；`worktree_path = Some(...)` | `output` 尾部追加：`[worktree] 变更已保留在 {path}（分支 {branch}），请检视后合并回主工作区` |
| **无变更** | `remove(&session, discard=true)`（无风险，直接清目录/分支/状态）；`worktree_path = None` | 原样 output |
| **检测失败**（git 命令错误等） | 保守保留 worktree + `worktree_path = Some(...)`，warn 日志 | 同有变更分支（宁可多留不可丢工作） |

变更检测直接复用 `remove` 的 fail-closed 探测逻辑（探测与删除拆开调用，避免"探测有变更→仍删"的竞态）。

### 3.5 命名与生命周期

- worktree 名 = `agent-{agent_id}`（`create_for_agent` 既有约定），agent_id 即 sidechain session_id（`{agent_type}-{nanos}`），天然唯一。
- 生命周期兜底：`WorktreeManager::cleanup_stale` 已只清 `agent-*` 无变更项——本设计**不新增 GC**；有变更的树由用户/主智能体处理，长期残留属用户决策（与 claude-code worktree 保留策略一致）。

## 4. 改动清单（约 200 行）

1. **`ava-server/src/assembly/mod.rs`**：`AssemblyDeps` 增加 `worktree_manager: Option<Arc<WorktreeManager>>`（`Default = None`）；测试构造点补 `worktree_manager: None`（4 处，同 P1-5 先例）。
2. **`ava-server/src/subagent/host.rs`**：
   - `run_inner` 插入 §3.3 的 3.5a/b 与 4' 切换；
   - 步骤 8' 变更检测三分支 + `worktree_path` 回填 + output 提示；
   - `SubAgentResult` 构造点字段更新。
3. **`ava-server/src/sessions/mod.rs`**（或装配点）：生产 `worktree_manager` 构造（workspace 是 git 仓库时 `Some`，否则 `None`）。
4. **`ava-toolkit`**：`SpawnAgent` 工具 schema 已透传 isolation（workflow 侧已通），核对主会话 `DelegateTaskTool` 参数说明补充 worktree 语义描述（约 5 行）。
5. **测试**：
   - 单元：isolation 判定优先级（opts > def）；manager 为 None 时硬失败文案；无变更自动清理（git 仓库 fixture，Windows 路径跑通）；有变更保留 + output 提示断言；worktree_path 指向 `agent-{id}` 目录且子 run 文件操作落在树内（`WriteFile` 后断言树内文件存在、主工作区无该文件）。
   - 集成（计划风险项要求）：Windows 下 `git worktree add` 全链路（`ava-server/tests/` 或 `subagent/host.rs` 集成测试模块）。

## 5. 验收标准

- `isolation` 未设：全量 `cargo test -p ava-server` 行为与现状一致。
- `isolation: "worktree"`：子 run 写文件落在 worktree；有变更时 `SubAgentResult.worktree_path` 非空且 output 含合并提示；无变更时目录被清理（`worktrees_dir` 下无 `agent-*` 残留）。
- workflow 链路：`AgentRunParams.isolation = "worktree"` 端到端生效（adapter 透传已就位，宿主执行补齐后即通）。
- `rg "worktree_path: None" ava-server/src/subagent/` 仅剩默认构造处（硬失败/非隔离路径）。

## 6. 风险与回滚

- **非 git 工作区**：硬失败文案引导（§3.2），不会产生半隔离状态。
- **worktree 分支污染**：分支名固定 `worktree/agent-*` 命名空间，`cleanup_stale` 可回收；无变更自动删除路径不产生分支残留。
- **工具相对路径语义**：environment 分节显式告知子代理 workspace 根为 worktree 路径（P0-3 已注入），模型侧歧义低；实现时核对 `assemble.rs` 的 workspace_path 消费点（todo / 指纹）确认无隐式主工作区引用。
- **回滚**：`worktree_manager = None` 即全链路退化为现状（唯一入口是装配注入）；代码回滚点集中在 `run_inner` 3.5 段与结果语义段。
