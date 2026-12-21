---
title: worktree 对齐 dsh 优化方案：.agents 目录布局 + 宿主发布 + git pin
description: 将 ava-worktree 的 .claude/ 布局改为 .agents/ 对齐 dsh 设计，新增走宿主受信层的 git 发布面，并补齐 git 子进程 pin；含迁移策略、代码触点、实施步骤与验收标准。
keywords: ava-worktree, .agents, dsh 对齐, 宿主发布, git pin, 迁移, 优化方案
author: AI 助手
date: 2026-12-20
updated: 2026-12-20
status: done
category: solutions
---

# worktree 对齐 dsh 优化方案

> 依据：[dsh-openworker-git-worktree-broker-comparison-20261220.md](../report/dsh-openworker-git-worktree-broker-comparison-20261220.md)（三仓源码实测）。
> 决策记录：目录布局见 [ava-worktree ADR-001](../ava-worktree/decisions/adr-001-worktree-agents-layout.md)；发布信任边界见平台级 [ADR-001 git 发布走宿主](../../decisions/adr-001-git-publish-via-host.md)。本文是实现方案，不重复论证取舍。

## 0. 决策一览

| 编号 | 决策 | 对标 |
| --- | --- | --- |
| D1 | worktree 目录 `.claude/worktrees` → `.agents/worktrees`，状态目录 → `.agents/worktree-state`，池内运行时写 `.gitignore "*"` | dsh `packages/experimental/worktree` |
| D2 | git 远端发布走宿主受信层：用户 UI 发起 → ava-server 受信模块执行；v1 agent 工具面零发布工具 | dsh forge-bundle GitHub provider |
| D3 | ava-worktree 全部 git 子进程补 pin（hooks/filter/config/凭据防挂起） | dsh checkout-safety + openworker export pin |
| D4 | 条件核实项：引入 OS 级沙箱时按 dsh 结构校验做 linked-worktree git 目录授权 | dsh sandbox-policy-git |

## 1. 现状与差距

- `crates/ava-worktree/src/manager.rs:16`：`WORKTREES_DIR = ".claude/worktrees"`（claude-code 对齐遗留）；`manager.rs:80`：状态目录 `<repo>/.claude/worktree-state`；`git.rs:35`、`slug.rs:3` 文档注释同款。
- [ava-crates-code-review.md:139](../report/ava-crates-code-review.md) 早已记录「与 ava 的 `.ava/` 约定不一致」的品牌问题。
- git 子进程仅有 `GIT_TERMINAL_PROMPT=0` / `GIT_ASKPASS=''`（`git.rs:21`），无 hooks/filter/config pin。
- 无任何 git 发布面；`ava-toolkit/src/worktree_tools.rs` 的 `enter_worktree`/`exit_worktree` 不经硬编码路径（经 manager），改名零触点。
- `ava/.gitignore` 无 worktree 相关条目（池内未防 git 追踪）。

## 2. D1：`.claude/` → `.agents/`

### 2.1 目标布局

```
<repo 根（canonical）>/
├── .agents/
│   ├── worktrees/          # WORKTREES_DIR（池；运行时写入 .gitignore "*"）
│   │   ├── .gitignore      # 内容 "*"（自隐藏）
│   │   └── <slug>/         # 各 worktree
│   └── worktree-state/     # 状态目录（同样池内 .gitignore "*"）
│       ├── .gitignore
│       └── <slug>.json     # WorktreeSession 状态文件
└── .git/worktrees/<slug>/  # git 元数据（不变）
```

- 落点纪律不变：仍用 canonical git root 解析，worktree 永落**主仓库** `.agents/worktrees/`，防嵌套（`git.rs:35` 注释同步更新）。
- 分支命名、slug 校验、fail-closed 变更检测、cleanup_stale 临时 slug 模式**全部不变**——本次只动目录常量与注释。
- `.agents/` 语义定位为「工作区级 agent 运行态资产」（对齐 dsh）；与 `.ava/`（随仓库共享的配置资产：skills/workflows/mcp.json）分离。

### 2.2 存量迁移策略（默认不迁移）

- **决策**：启动时若检测到旧 `.claude/worktrees` 或 `.claude/worktree-state` 存在 → 记 warn 日志提示；`cleanup_stale` 扩展为同时扫描旧目录（仍只匹配临时 slug 模式，绝不碰用户命名 worktree）。旧命名 worktree 由用户自行 `git worktree remove`/move。
- 否决的自动迁移方案（`git worktree move` + 状态 JSON 路径重写）：需处理 move 失败分支与 JSON 字段改写，收益仅是保住 dev 期存量（worktree 本就可弃可重建），成本不匹配。
- 状态兼容影响：旧状态 JSON 中的 `worktree_path` 指向旧目录，resume 场景按「路径不存在」既有失败路径处理（fail-closed），不新增兼容 shim。

### 2.3 代码触点清单

| 文件 | 改动 |
| --- | --- |
| `ava-worktree/src/manager.rs:16` | `WORKTREES_DIR = ".agents/worktrees"` |
| `ava-worktree/src/manager.rs:73-80` | `worktrees()` / 状态目录路径 + 池初始化（mkdir + 写池内 `.gitignore "*"`，两目录同法） |
| `ava-worktree/src/manager.rs`（cleanup_stale） | 增加旧目录扫描分支 |
| `ava-worktree/src/manager.rs`（init） | 旧 `.claude/*` 探测告警 |
| `ava-worktree/src/git.rs:35`、`slug.rs:3` | 注释更新 |
| `ava-worktree/src/*_tests.rs` | 路径断言、`.gitignore` 存在性断言、旧目录告警断言 |

文档同步：[../design/ava-worktree-design.md](../design/ava-worktree-design.md)（§二 worktrees_dir 等）、[../ava-server/solutions/subagent-worktree-isolation-design.md](../ava-server/solutions/subagent-worktree-isolation-design.md):40 存储约定行。

## 3. D2：发布走宿主

### 3.1 信任边界

- **宿主 = ava-server 受信层**（secrets.json custody 所在，project rules §4.3）+ **ava-app 触发/展示面**。边界不是进程（agent harness 同在 ava-server 内），而是：不在 agent 工具注册表 + 凭据仅在受信模块解密。
- **v1 agent 工具面零发布工具**：不注册 `publish` 类工具；发布由用户在 UI 发起（任务卡/团队卡 deliverable「发布」按钮、worktree 审查视图）。这与管家「确认面唯一」审批模型一致。
- 未来若团队协作需要成员自动发布 → 另立 ADR：有界请求工具（submission/branch/expected_head）+ 管家审批卡。

### 3.2 数据流

```
ava-app UI（发布按钮）
  → POST /worktrees/publish { worktree_path, branch, expected_head? }
  → ava-server::publish（受信模块）
      1. 校验 worktree_path 属于本仓 .agents/worktrees（防注入任意路径）
      2. 从 secrets.json 取 `git:{host}` 凭据（如 git:github.com）
      3. 调 ava-worktree::publish 执行器（固定 argv + pin 环境）
      4. 收据原子落盘 <repo>/.agents/worktree-state/publish/<op_id>.json
  ← Outcome{ Published{observed_head} | Rejected{reason} | Unknown }
```

### 3.3 执行器 API（ava-worktree 新增 `publish.rs`）

```rust
/// 纯 git 子进程封装：凭据仅作参数传入，crate 不读任何存储。
/// remote 固定取仓库自身 origin；请求体不得携带 URL/凭据/额外参数。
pub async fn publish(input: PublishInput) -> Result<PublishOutcome, WorktreeError>;

pub struct PublishInput {
    pub repo_root: PathBuf,
    pub branch: String,            // 只允许 refs/heads/ 普通分支名
    pub expected_head: Option<String>, // CAS 安全网
    pub credential: HostCredential,    // 由受信调用方注入
}

pub enum PublishOutcome {
    Published { observed_head: String }, // 推后 ls-remote 校验
    Rejected { reason: RejectionReason }, // 分叉/拒绝/校验失败
    Unknown,                              // 超时/断连：必须人工核对远端
}
```

- argv：`git push --porcelain origin <branch>`；`expected_head` 一致时附 `--force-with-lease=refs/heads/<branch>:<expected_head>` **仅作 CAS 安全网**；**禁 `--force`、禁绕过 lease**（对齐团队 P0-3 合并纪律）。
- 推后 `git ls-remote origin refs/heads/<branch>` 校验 observed head。
- Unknown 语义继承 openworker：断连 ≠ 可直接重推，收据必须记 Unknown 并要求人工核对。
- 失败可重试（Rejected/Unknown 均落收据，无 durable dispatch 队列——v1 非目标）。

### 3.4 凭据注入边界

- secrets.json 新增 key `git:{host}`（值 = PAT/token）；仅 `ava-server::publish` 读取。
- 注入方式：子进程环境 `GIT_HTTP_EXTRA_HEADER` 式注入（`-c http.extraHeader=Authorization: Basic ...`，值经 Zeroizing 包装）；stderr 不透传原始内容、日志脱敏（openworker `process.rs` 同款纪律）；凭据永不进 agent 工具环境、transcript、错误冒泡文本。
- 跨平台：不继承 openworker git-broker 的 Unix-only 约束；同一执行器 Windows/Linux 均须测试（ava Windows 优先）。

### 3.5 影响面

| 层 | 改动 |
| --- | --- |
| `ava-worktree/src/publish.rs`（新） | 执行器 + Outcome/RejectionReason + pin 环境复用（见 D3） |
| `ava-server`（新受信模块 + 路由） | 路径校验、凭据解析、收据落盘、路由注册 |
| `secrets.json` schema | key `git:{host}` |
| `ava-app`（`src/api/worktrees.ts` + 审查视图按钮） | 发布触发 + 收据展示（local diff 预览沿用现有文件工具读取） |

### 3.6 非目标（v1）

PR 创建（GitHub API，留 v1.5）、多远端选择、agent 自动发布、durable dispatch 重放队列。

## 4. D3：git 子进程 pin（ava-worktree 全部子进程）

| 项 | 内容 | 防什么 |
| --- | --- | --- |
| argv | 全局 `--no-pager`；`-c core.hooksPath=`（空值禁 hooks，覆盖 post-checkout 等）；`-c credential.helper=`（空值禁凭据管理器） | 仓库配置的程序执行 / 交互挂起 |
| env | `GIT_TERMINAL_PROMPT=0`、`GIT_ASKPASS=''`（既有）+ `GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL` 指向空设备（POSIX `/dev/null`，Windows `NUL`） | 系统/全局配置注入 |
| 执行纪律 | stdin 关闭、输出上限（1 MiB）+ 超时（30s，push 可放宽 120s）、子进程组终止 | 挂起与失控输出 |

- 边界声明：pin 只约束 manager/publish 执行器的子进程；agent 经 shell 工具自跑 git 不在此边界内（归沙箱/审批管）。
- 未来接入 checkout 场景（如 `--no-checkout` 改全量 checkout）时，补 dsh checkout-safety（禁 process/smudge filter）；export 场景补 openworker pin（禁 `filter.*`/`core.worktree`/shallow/replace refs）——当前 ava 无这两类场景，只留 TODO 锚点不实现。

## 5. D4：条件核实项（不在本次实施）

引入 OS 级沙箱（workspace-write 式窄写根）时，linked worktree 的 `.git` 元数据在主仓，将复现 dsh 的「沙箱下无法 commit」问题。届时按 dsh `sandbox-policy-git` 方案：仅当目录布局确为 `git worktree add` 产物才授权共享 Git 目录，拒绝子目录提权，每次访问重校验。当前 ava 文件工具边界覆盖整仓（worktrees 在仓内），不阻塞。

## 6. 实施步骤

1. **D1 + D3（一并）**：目录常量/注释/池 `.gitignore`/cleanup 扩展/旧目录告警 + pin。验证：`cargo test -p ava-worktree` 全绿；新增断言见 §2.3/§7。
2. **D2 执行器**：`ava-worktree::publish` + 集成测试（本地 bare remote，真实 git 子进程）。验证：`cargo test -p ava-worktree`。
3. **D2 宿主集成**：ava-server 受信模块/路由 + secrets key + ava-app API/按钮。验证：`cargo test -p ava-server`；浏览器冒烟（真实 GitHub 远端，走真实 API）。

## 7. 测试与验收

- 单测（临时 git 仓库，`std::env::temp_dir().join(format!("ava_worktree_{}", pid()))` 模式）：池 `.gitignore "*"` 存在且 `git status --porcelain` 不含 `.agents/` 条目；旧 `.claude/*` 探测触发告警；slug/变更检测回归不变。
- publish 集成测试：新分支推送成功且 observed head 一致；expected_head 不符 → `Rejected` 且远端 tip 未变；输出/错误文本不含凭据串；Unknown 路径落收据。
- 手动冒烟：enter/exit/resume 往返；UI 发布到真实远端并核对收据与远端 tip。
- 全量回归：改动公共 crate 后 `cargo test`（按规范 §5.1）。

## 8. 风险

| 风险 | 缓解 |
| --- | --- |
| `.agents/` 与其他工具/约定撞名 | dsh 同名约定即兼容面；ava 内 `.ava/`（配置）与 `.agents/`（运行态）语义分立并在规范补一行说明 |
| 旧状态 JSON resume 失效 | fail-closed 既有路径 + 启动告警；dev 期存量可弃 |
| 凭据经错误文本泄露 | stderr 不透传 + 脱敏断言进测试 |
| `--force-with-lease` 误覆盖他人推送 | 仅作 CAS 安全网且默认不带；禁 `--force`；分叉一律 Rejected 交人工 |
