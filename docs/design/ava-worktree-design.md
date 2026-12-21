---
title: ava Worktree 集成设计方案
description: 制定在 ava 中实现 git worktree 隔离的完整方案，包括是否新建 ava-worktree crate 的决策、crate 分层、核心 API、工具层、子智能体集成与安全设计。
keywords: ava, worktree, crate, 隔离, 子智能体, git, 设计决策
author: AI 助手
date: 2026-08-21
updated: 2026-08-21
status: draft
category: design
---

# ava Worktree 集成设计方案

> 前置分析：[`docs/report/claude-code-worktree-analysis.md`](../report/claude-code-worktree-analysis.md)
> 本文回答两个问题：**是否单独建立 `ava-worktree` crate**，以及**如何分层集成**。

## 一、决策：单独建立 `ava-worktree` crate（推荐）

### 结论

**推荐单独建立 `ava-worktree` crate**，位于 `ava/crates/ava-worktree`。

### 理由

1. **依赖方向清晰，避免循环依赖**。当前依赖图：
   ```
   ava-agents ──> ava-tools ──> ava-providers
   ava-engine ──> ava-agents / ava-hooks / ava-transcript / ava-tools
   ava-toolkit ──> ava-tools / ava-providers
   ```
   worktree 需要同时被 **多个 crate** 消费：
   - `ava-toolkit`（工具层：`enter_worktree` / `exit_worktree` 工具）
   - `ava-agents`（子智能体隔离：`SubAgentOptions.isolation`）
   - `ava-engine`（会话状态持久化、CWD 覆盖）
   - `ava-cli`（`--worktree` 启动参数、`--resume` 恢复）

   若把 worktree 放进 `ava-toolkit`，则 `ava-agents` 依赖 `ava-toolkit` 会引入不必要的工具注册表/workspace 耦合；放进 `ava-agents` 则 `ava-toolkit` 反过来依赖 agents，方向反了。**独立 crate 作为被多个上层 crate 依赖的叶子节点**，依赖方向最干净。

2. **职责单一、可独立测试**。worktree 本质是"git 子进程封装 + 路径安全 + 状态管理"，与工具协议、agent 循环、LLM 提供方都无关。独立 crate 可针对 git 交互做纯单元测试（用临时 git 仓库），无需拉起整个引擎。

3. **与 `ava-hooks` 平行**。`ava-hooks` 是自足的生命周期钩子 crate（不依赖 engine），worktree 同样自足（只依赖 `std`/`tokio`/`serde`/`git2` 或子进程）。语义上两者都是"横切能力"，独立更一致。

4. **对齐 claude-code 结构**。claude-code 中 worktree 是独立模块（`src/utils/worktree.ts`），被工具层、agent 层、workflow 层三方消费。独立 crate 忠实还原这个边界。

### 备选方案与取舍

| 方案 | 优点 | 缺点 | 结论 |
|------|------|------|------|
| **新建 `ava-worktree`（推荐）** | 依赖方向干净、可独立测试、语义清晰 | 多一个 crate | ✅ |
| 加入 `ava-toolkit` | 少一个 crate | `ava-agents` 需依赖 toolkit（耦合工具注册表）；工具/隔离逻辑混杂 | ❌ |
| 加入 `ava-agents` | 与子智能体隔离就近 | `ava-toolkit` 需反向依赖 agents；会话级 worktree 无处安放 | ❌ |
| 加入 `ava-engine` | 与状态管理就近 | 引擎已较重；工具层无法复用；违反单一职责 | ❌ |

## 二、crate 分层与依赖

```
ava/crates/
├── ava-worktree/          # 新增：git worktree 核心（自足）
│   ├── src/
│   │   ├── lib.rs         # 公共 API 导出
│   │   ├── git.rs         # git 子进程封装（worktree add/remove、status、rev-list）
│   │   ├── slug.rs        # slug 校验 + flatten（防路径穿越）
│   │   ├── session.rs     # WorktreeSession 数据结构 + 状态持久化
│   │   ├── manager.rs     # WorktreeManager：创建/保留/清理/变更检测
│   │   └── hook.rs        # WorktreeCreate/WorktreeRemove hook 抽象（可选，v2）
│   └── Cargo.toml
├── ava-toolkit/           # 消费：enter_worktree / exit_worktree 工具
├── ava-agents/            # 消费：SubAgentOptions.isolation = "worktree"
├── ava-engine/            # 消费：CWD 覆盖、会话恢复
└── ava-cli/               # 消费：--worktree 启动参数
```

依赖方向：`ava-worktree` 只依赖 `serde`/`tokio`/`serde_json`（可选 `git2`），被上层 crate 依赖，**不反向依赖任何 ava crate**。

## 三、核心 API 设计

### 3.1 数据结构：`WorktreeSession`

对齐 claude-code 的 `WorktreeSession`：

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeSession {
    pub original_cwd: PathBuf,        // 进入 worktree 前的目录
    pub worktree_path: PathBuf,       // worktree 绝对路径
    pub worktree_name: String,        // slug
    pub worktree_branch: Option<String>, // worktree/<slug>
    pub original_branch: Option<String>,
    pub original_head_commit: Option<String>, // 基线 commit（变更检测）
    pub session_id: String,
    pub hook_based: bool,
    pub sparse_paths: Vec<String>,    // 可选 sparse-checkout
}
```

### 3.2 核心类型：`WorktreeManager`

```rust
pub struct WorktreeManager {
    repo_root: PathBuf,               // find_canonical_git_root 结果
    worktrees_dir: PathBuf,           // <repo_root>/.agents/worktrees
}

impl WorktreeManager {
    /// 创建（或快速恢复）一个会话级 worktree。
    pub async fn create_for_session(&self, session_id: &str, slug: &str)
        -> Result<WorktreeSession, WorktreeError>;

    /// 创建（或恢复）一个子智能体 worktree（不触全局会话状态）。
    pub async fn create_for_agent(&self, agent_id: &str)
        -> Result<WorktreeSession, WorktreeError>;

    /// 保留 worktree（keep）。
    pub async fn keep(&self, session: &WorktreeSession) -> Result<(), WorktreeError>;

    /// 删除 worktree（remove，含 fail-closed 变更检测）。
    pub async fn remove(&self, session: &WorktreeSession, discard: bool)
        -> Result<ChangeSummary, WorktreeError>;

    /// 清理过期子智能体 worktree（只匹配临时 slug 模式）。
    pub async fn cleanup_stale(&self, active_session_id: Option<&str>)
        -> Result<Vec<PathBuf>, WorktreeError>;
}
```

### 3.3 变更检测（fail-closed）

```rust
/// 返回 Ok(None) 表示"无法确定状态"（fail-closed，拒绝删除）。
pub async fn count_changes(
    worktree_path: &Path,
    original_head_commit: Option<&str>,
) -> Result<Option<ChangeSummary>, WorktreeError>;

pub struct ChangeSummary {
    pub changed_files: usize,   // git status --porcelain 行数
    pub commits: usize,         // git rev-list --count <base>..HEAD
}
```

规则（对齐 claude-code）：
- `git status` 或 `git rev-list` 退出非零 → 返回 `None`（fail-closed）。
- `original_head_commit` 为 `None`（hook-based）→ 返回 `None`。
- 有未提交文件或新提交，且未显式 `discard` → 拒绝删除。

### 3.4 slug 校验

```rust
/// 校验并拍平 slug：每段只允许 [a-zA-Z0-9._-]，总长 ≤ 64，拒绝 . / ..
/// user/feature → user+feature（防 git ref D/F 冲突 + 目录穿越）。
pub fn validate_slug(input: &str) -> Result<String, WorktreeError>;
```

## 四、工具层集成（ava-toolkit）

新增两个工具，绑定到 `Workspace`（路径边界）：

| 工具 | 输入 | 输出 | 风险 |
|------|------|------|------|
| `enter_worktree` | `{ name?: string }` | `{ worktree_path, worktree_branch }` | 需审批（创建目录/分支） |
| `exit_worktree` | `{ action: "keep"\|"remove", discard_changes?: bool }` | `{ action, worktree_path, discarded_files?, discarded_commits? }` | `remove` 为破坏性操作 |

在 `ava-toolkit/src/lib.rs` 的 `builtin_tools` / `builtin_registry` 中注入，并接收一个 `Arc<WorktreeManager>`。

关键：工具需能**重定向文件/shell 工具的 cwd** 到 worktree 路径。参考 claude-code 的 `runWithCwdOverride`，在 `Workspace` 层增加一个"当前活动 worktree 根"概念，使 `read_file`/`write_file`/`run_shell` 在 worktree 会话内解析到 worktree 路径。

## 五、子智能体集成（ava-agents）

`SubAgentOptions`（[`host.rs`](../../ava/crates/ava-agents/src/host.rs)）已有预留字段：

```rust
/// 隔离模式（预留：none / worktree）。
pub isolation: Option<String>,
```

将其接入真实实现：
1. `worker.rs` / `task_tool.rs` 中，当 `isolation == Some("worktree")` 时，调用 `WorktreeManager::create_for_agent`。
2. 子智能体结束（`cleanup_worktree_if_needed`）：
   - **有变更** → 保留，返回 `worktree_path` 供主 Agent 合并。
   - **无变更** → 自动删除。
   - **hook-based** → 始终保留。
3. `SubAgentResult` 增加可选 `worktree_path` 字段，返回给主 Agent。

## 六、会话状态集成（ava-engine / ava-cli）

1. **CWD 覆盖**：会话进入 worktree 后，engine 的工具执行 cwd 需指向 worktree 路径。参考 claude-code 的 `process.chdir` + `setCwd`，在 ava 的会话状态中维护 `active_worktree: Option<WorktreeSession>`。
2. **状态持久化**：`WorktreeSession` 序列化到项目 config（`<data_dir>/projects/<project>/settings.json`，参考 [`config.rs`](../../ava/crates/ava-cli/src/config.rs) 的 `SavedSettings`），支持 `--resume` 恢复。
3. **CLI 参数**：`ava-cli` 增加 `--worktree` 启动参数，启动时创建 worktree 并 chdir。

## 七、安全设计

1. **slug 白名单 + flatten**：防路径穿越（与 claude-code 一致）。
2. **fail-closed 删除**：无法确认状态就拒绝删除。
3. **临时 worktree 隔离**：`cleanup_stale` 只匹配临时 slug 模式，绝不碰用户命名 worktree。
4. **凭据防挂起**：git 子进程设置 `GIT_TERMINAL_PROMPT=0`、`GIT_ASKPASS=''`、stdin 忽略。
5. **失败不回退**：隔离创建失败时 fail-closed，不静默回退到共享 cwd（避免并发写竞态）。

## 八、测试策略

- **单元测试**（`ava-worktree`）：用临时 git 仓库验证 `validate_slug`、`worktree add/remove`、`count_changes`、`cleanup_stale`。
- **工具测试**（`ava-toolkit`）：`enter_worktree`/`exit_worktree` 在临时仓库上的端到端。
- **子智能体测试**（`ava-agents`）：`isolation: "worktree"` 时子智能体在独立分支工作，无变更自动清理，有变更保留。

> 依据项目规范：测试时使用真实 API 调用，不使用模拟数据。git 交互测试基于真实临时仓库。

## 九、实施步骤（建议顺序）

1. **创建 `ava-worktree` crate**：`git.rs`（子进程封装）+ `slug.rs` + `session.rs` + `manager.rs`，含单元测试。
2. **接入 `ava-toolkit`**：新增 `enter_worktree` / `exit_worktree` 工具 + CWD 重定向。
3. **接入 `ava-agents`**：实现 `isolation: "worktree"` 子智能体隔离。
4. **接入 `ava-engine` / `ava-cli`**：会话状态持久化 + `--worktree` 启动参数 + `--resume` 恢复。
5. **（可选 v2）Hook 后端**：`WorktreeCreate` / `WorktreeRemove` hook 抽象，支持非 git VCS。
6. **（可选 v2）sparse-checkout / symlinkDirectories**：大仓库性能优化。
7. **（可选 v2）workflow-engine 隔离**：若 ava 引入 workflow 引擎，接入 `isolation:'worktree'`。

## 十、风险与边界

| 风险 | 说明 | 缓解 |
|------|------|------|
| Windows 路径 | git 子进程在 Windows 的路径处理 | 用 `git -C` 传绝对路径，测试覆盖 Windows |
| 大仓库性能 | fetch 慢 | 复用 claude-code 的快速恢复 + 跳过重复 fetch |
| 并发写竞态 | 隔离创建失败不能静默回退 | fail-closed |
| 状态恢复 | `--resume` 需还原 worktree 上下文 | 持久化 `WorktreeSession` 到项目 config |
