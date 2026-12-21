---
title: git worktree vs git broker：dsh 与 openworker 设计对比
description: 基于三仓源码实测，对比 dsh（deepseek-harness）与 openworker harness 在 git worktree 隔离与 git broker 发布面两条线上的设计差异，并给出 ava 的位置判断与可借鉴清单。
keywords: git worktree, git broker, dsh, openworker, 沙箱, 交接, 发布, bundle, ava, 对比分析
author: AI 助手
date: 2026-12-20
status: done
category: report
---

# git worktree vs git broker：dsh 与 openworker 设计对比

> 口径：dsh 基于本地仓 `deepseek-harness`、openworker 基于 `openworker/harness`（commit `5cc16c23`）、ava 基于 `ava/crates` 源码实测；结论均带文件证据。只写实现态事实与对比判断，不做路线图承诺。
> 关联文档：[ava Worktree 集成设计](../design/ava-worktree-design.md)、[子代理 worktree 隔离设计](../ava-server/solutions/subagent-worktree-isolation-design.md)、[ava vs OpenWorker 团队设计对比](ava-vs-openworker-team-design-comparison-20261219.md)、[三仓分层对比](ava-dsh-openworker-harness-layering-comparison-20261219.md)。

## 0. 结论先行

1. **worktree 与 broker 不是竞争关系，而是同一条交付管线上的两段**：worktree 解决「在哪里干活」（checkout 级执行隔离），broker 解决「产物怎么出去」（对远端的发布收权）。
2. **dsh = 自服务 worktree + 无 broker**：模型工具 / 服务 API / UI 三入口自建 worktree，git 本地写靠「linked-worktree git directory grant」在沙箱内按结构校验放行；远端发布交给宿主 GitHub provider（登录态），无受信中间人。
3. **openworker = 控制器预置 worktree + 受信 broker**：worktree 由可信控制器幂等预置，agent 只有三个只读 git 命令；产物以 git bundle 交接（不 checkout），远端发布全部收进 `git-broker`（Grant 数据化授权 + CAS 推送 + durable receipt）。
4. **ava 位置**：自管 `ava-worktree` crate（会话级 + 子代理级、fail-closed 变更检测）≈ dsh 范式的 Rust 版；无 broker，团队协作 git 语义缺位（P0-3 待做）。
5. ava 最值得吸收的三点：**仓库配置防执行 pin**（两家都有、ava 没有）、**linked worktree × 沙箱目录授权**（ava-sandbox 必然遇到的同款问题）、**bundle 化交接 + Grant 化发布**（P0-3 落地时的发布面形态）。

## 1. 两条线在交付管线中的位置

```
建树(worktree) → 本地写 → 交接 → 合并 → 发布远端
```

| 环节 | dsh | openworker | ava |
| --- | --- | --- | --- |
| 建树 | 自服务（工具/API/UI） | 控制器预置 | WorktreeManager |
| 本地写 | agent shell + 沙箱 grant 放行 `.git` | agent 无写面（只读三命令） | agent 经封装子进程 |
| 交接 | 活 checkout（forge 直接读） | bundle + Export/Receipt/Manifest | worktree_path + 提示文本 |
| 合并 | 宿主侧 PR 流 | integrate：CAS 快进 | 未实现（P0-3 规划 --ff-only） |
| 发布 | forge-bundle GitHub provider（宿主登录态） | git-broker：Grant + CAS push | 无 |

## 2. dsh：会话内自服务 worktree（无 broker）

### 2.1 生命周期（`packages/experimental/worktree/`）

- **三入口**：服务 API `ctx.worktrees.create/enter/exit/restore`；模型工具 `enter_worktree({name?, from?})`（进入优先，`WORKTREE_NOT_FOUND` 才创建，从不 fetch）与 `exit_worktree()`（回来源 checkout，保留文件与分支）（`tool-worktree/README.md:28,37,47`）；UI forge 面板 New worktree（base 分支选择，远程分支单分支受限 fetch）。
- **位置与命名**：`<checkout 根>/.agents/worktrees/<name>`，池内 `.gitignore "*"`；自动名 `dsh-<sessionUUID 前 8>-<4hex>`（`worktree/README.md:47`）。
- **创建**：默认解析 HEAD；`fetch:true` 仅允许 `refs/remotes/<remote>/<branch>` 且以固定参数在 Session 沙箱内执行；`git worktree add --no-checkout -b <branch>` 后经 `ctx.workingDirectory.set` 进入；不复制未提交文件（`worktree/src/index.ts:363`、README.md:35）。
- **状态持久化**：只追加 Session log 事件（`plugin:worktree/created|entered`），无独立投影——**会话日志即事实源**（README.md:43,65）。
- **归档/删除**：非 force remove、保留分支与提交；tracked/untracked/submodule/锁/detached HEAD 一律保留；有未归档 Session 引用保留；清理因「用户归档即授权」**不受沙箱约束**；`retainOnArchive` 由 forge 面板管理（README.md:43）。

### 2.2 两个特色安全设计

- **checkout-safety（禁仓库配置代码执行）**：checkout 全程禁用 required process filter、smudge/clean filter 与隐式下载；非法/截断 filter 配置报错并保留未填充 checkout；replacement refs、继承 attribute 均按所选 checkout attributes 处理（`tests/checkout-safety.spec.ts` 10 个场景）。核心命题：**从仓库 checkout 不能被仓库自己的配置武器化**。
- **linked-worktree git directory grant**（`.agents/notes/implemented/architecture/2026-11-18-linked-worktree-git-directory-grant.md`）：linked worktree 的 objects/refs 在主仓 `.git`，workspace-write 沙箱下 agent 无法 commit——`@deepseek-ai/dsh-sandbox-policy-git` **仅当目录布局确为 `git worktree add` 产物**（`.git` 指针文件 → `<common>/worktrees/<name>`、`commondir` 回指、`gitdir` 回链；`<common>` 与 Session 目录互不包含）才把共享 Git 目录注册为可写根；显式拒绝「可写 worktree 子目录 ⇒ 提权到整个仓库」；每次目录访问 waterfall 之后全量重校验；Windows 不授予（README "Which directories qualify" 5 条）。代价：Session 因此可写主仓 `hooks`/`config` 及其他 worktree 管理目录（明示接受的 trade-off）。

### 2.3 无 broker

全仓大小写不敏感 grep "broker" 无任何 git 语义命中。git 网络面拆在两处：fetch 由 worktree 服务固定参数执行；push/PR 由 forge-bundle 的 GitHub provider（宿主 CLI 登录态）承担（`client-ui-forge/README.md:28,34`）。即：**发布信任锚是宿主而非受信 broker**，无 CAS、无 receipt、无 durable dispatch 语义。

## 3. openworker：控制器 worktree + bundle 交接 + 受信 broker

### 3.1 worktree：预置而非自服务（`runtime/src/team_workspace*.rs`）

- `team_workspace::prepare` 处理 `Selection::Worktree{path, repository, branch, base}`：先 `check-ref-format`、目标不与仓库元数据重叠；marker 落 `.openworker/workspaces/<operation_id>.json` 保证幂等，**不自动重放 `worktree add`**（`team_workspace.rs:527-583`）。
- 路径默认 `.openworker/teams/{team}/workers/{instance}`；分支 `ow/{team}/<digest(team/instance) 前 24>`；base 必须是 40/64 位固定 hex SHA（不做含网络语义的「解析 HEAD/分支」）（`team_workspace_defaults.rs:21-23,52-57`）。
- agent 起点即树内（无 enter/exit 语义——worktree 在会话开始前就绪）。
- 注：早期团队对比文档中「scratch_directory/worktrees/<repo>/<task>」的说法来自 persona 层描述；harness runtime 实测路径以 `team_workspace_defaults.rs` 为准。

### 3.2 交接：bundle 化、不 checkout（`runtime/src/coding_handoff/`）

- agent 侧 git 面只有三个只读固定命令 `git_status/git_diff/git_log`（禁 filter/included config、10s 超时）（`coding/git.rs:150-244`）。
- 产物三件套：`Export{operation_id, scope_digest, repository, directory, object_format, base_commit, submitted_commit}` + `Receipt{path/project_root/branch/initial_commit}` + Manifest；落 `.openworker/handoffs/<op>/{request.json, receipt.json, source.bundle}`（`coding_handoff/git.rs:21-29,73-80`）。
- `git::export` 先 **pin 校验仓库**（禁 `filter.*`/`include.*`/`worktreeconfig`/`core.worktree`/`core.sshcommand`、shallow/partialclone/promisor/replace refs，object format 匹配，base 必须是 submitted 祖先）再 `git bundle create`（≤64MiB）；`validate` 在一次性 scratch bare 仓逐对象验证（`git.rs:183-270,363-424`）。
- 「不 checkout」= 交接物只有 bundle + 元数据，不含工作树；发布/导入由控制器侧完成。
- transfer 为私有有界 ToolRunner 传输（非模型工具，32KiB chunk、checkout ≤128MiB、树条目 ≤10000）（`coding_handoff/transfer.rs:1-61`）。

### 3.3 合并与发布：CAS 全程

- **integrate**（`coding_handoff/integrate.rs`）：显式快进——脏树拒绝（porcelain 检查）；本地 bundle fetch 到 `refs/openworker/integrations/<op>`；`merge-base --is-ancestor expected_head submitted` 先验，分叉写 `rejected.json` 不重试；dispatch 前校验 HEAD==expected_head；`read-tree -u -m` + `update-ref --no-deref <branch> <submitted> <expected_head>` 完成 CAS 快进（语义等价 --ff-only，:1-2,101-240）。
- **git-broker crate**（`git-broker/`，Unix-only）：受信适配器，**agent 不带 URL/可执行/凭据/参数**（`lib.rs:1-2`）：
  - 授权数据化：`Grant{credential_env(仅环境变量名), repositories{github 精确 owner/repo, read_refs, write_prefixes}, expires_at_ms, revoked}` + `grant_digest` 绑定请求；`live()` 校验 TTL/吊销（`coding_handoff/publication.rs:9-26,111-118`）。
  - 受信执行环境（`process.rs`）：固定 git 二进制路径（/usr/bin/git）、`env_clear` + 最小 PATH、`GIT_CONFIG_NOSYSTEM=1`/`GIT_CONFIG_GLOBAL=/dev/null`、`core.hooksPath=/dev/null`、credential.helper 清空、protocol allowlist、fsckObjects、输出 ≤1MiB、45s 超时、进程组 SIGKILL、100ms 磁盘 watchdog（≤20000 条目/256MB）；stderr 不透传（:1,67-167）。
  - publish（`publication.rs`）：durable dispatch 位来自持久控制器——**断连 = Unknown，而非「可再推一次」**；远端 tip CAS（expected_head 不符 → Rejected 不尝试推送）；ancestry 强制快进（拒非 FF；`--force-with-lease` 仅是 CAS 不是越权许可）；bundle 大小/摘要/`git::validate` 三重校验；收据 `Outcome{Published{observed_head}/Rejected/Unknown}` 原子落盘、幂等重放、文件锁防并发（:12-149,220-329）。
  - agent 调用面只有 `github_broker.publish_code` 工具（submission_id/branch/expected_head），真实网络执行器**在核心 runtime 依赖图之外**（`publication.rs:1-2,297-377,424-425`）。

## 4. 逐维对比

| 维度 | dsh | openworker | ava（现状） |
| --- | --- | --- | --- |
| worktree 触发 | 工具/API/UI 三入口自服务 | 可信控制器 prepare 预置 | WorktreeManager（enter/exit 工具 + 子代理 isolation） |
| 路径约定 | `<checkout>/.agents/worktrees/<name>` | `.openworker/teams/{team}/workers/{instance}` | `<repo>/.claude/worktrees/<slug>`（`manager.rs:16`） |
| 分支命名 | 用户指定或 `dsh-<uuid8>-<4hex>` | `ow/{team}/<digest24>` | `worktree/<slug>` |
| base 解析 | HEAD 默认 + 受限单分支 fetch | 固定 hex SHA（不解析） | baseline commit 记录 |
| 进入语义 | `workingDirectory.set` 切 cwd | 会话起点即树 | 工具层 cwd 重定向（设计） |
| 状态持久化 | Session log 事件（无投影） | marker json 幂等 + receipt | worktree-state + 项目 settings（设计） |
| 退出/清理 | exit 回来源；归档后台清理保留分支 | 控制器侧 integrate/receipt | keep/remove + fail-closed 变更检测 + cleanup_stale |
| 防仓库配置执行 | checkout-safety：禁 process/smudge/clean filter | export pin：禁 filter.*/worktreeconfig/shallow/replace | **未覆盖**（仅 GIT_TERMINAL_PROMPT=0/ASKPASS=''，`git.rs:21`） |
| 沙箱 × git 写 | linked-worktree git-directory grant（结构校验） | 不需要（agent 无 git 写面） | **未覆盖**（ava-sandbox 待核实） |
| agent git 权限 | 本地 add/commit 放行 + 受限 fetch | 只读三命令 | 本地 git 经封装子进程 |
| 交接产物 | 活 checkout（forge localDiff 直读） | bundle + Export/Receipt/Manifest（≤64MiB + validate） | worktree_path + 提示文本 / deliverable 摘要 |
| 合并纪律 | 宿主侧 PR 流 | integrate：CAS 快进 + 分叉拒绝 | 未实现（P0-3 规划 --ff-only） |
| 远端发布 | forge-bundle GitHub provider（宿主登录态） | git-broker：Grant + CAS push + durable receipt | 无 |
| 凭据位置 | 宿主 CLI 登录态 | Grant.credential_env（仅环境变量名） | 无发布面；GIT_TERMINAL_PROMPT=0 防挂起 |
| 失败语义 | 沙箱拒绝 / 保留未填充 checkout | Unknown ≠ 可重试；receipt 幂等 | fail-closed 变更检测（删除侧） |

## 5. ava 的位置与可借鉴清单

### 5.1 位置判断

- `ava-worktree`（会话级 + 子代理级、有变更保留/无变更清理、临时 slug GC）与 dsh 的自服务 worktree 同构；保留语义比 dsh 的「归档一律保留」更细。
- 三家共享同一威胁模型：**git 是「仓库配置可武器化」的执行面**（filter/hooks/config）**+ 凭据/网络的悬挂点**。dsh 用「沙箱策略 + 结构校验」应对；openworker 用「收权 + 受信 broker」应对。ava 在这两个轴上都是空档：仓库 pin 未做、沙箱 × linked worktree 未处理、发布面不存在。
- ava worktree 与 dsh 一样是 linked worktree（`gitdir → 主仓 .git/worktrees/<name>`，`git.rs:47`），因此 dsh 遇到的「沙箱下无法 commit」问题在 ava-sandbox + workspace-write 下**必然同款复现**。

### 5.2 借鉴清单（按优先级）

1. **（P0）worktree git 子进程 pin 对齐两家**：`ava-worktree/src/git.rs` 增加 `--no-pager`、`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=/dev/null`、`core.hooksPath=/dev/null`、`credential.helper=` 清空、`protocol.*` allowlist；checkout/export 场景分别对齐 dsh checkout-safety（禁 process/smudge filter）与 openworker export pin（禁 `filter.*`/`core.worktree`/shallow/replace refs）。当前仅有 GIT_TERMINAL_PROMPT=0 / GIT_ASKPASS=''，覆盖面不足。
2. **（P0）linked worktree × ava-sandbox 的 git 目录授权**：ava 的 worktree 元数据在主仓 `.git/worktrees/`，workspace-write 沙箱下会陷入「无法 add/commit」或「放行过宽」二选一。dsh 的方案（布局结构校验 + 每次目录访问重校验 + 拒绝子目录提权）是现成答案；子代理隔离（P2-2）落地前必须核实 ava-sandbox 现状。
3. **（P1）团队交接产物 bundle 化**：P0-3 的「交接四元组」建议升级为 openworker 形态——deliverable 附 bundle/SHA，导出前 pin 校验，审核工具可离线 `git::validate`，不依赖成员 worktree 存活。
4. **（P1）发布面 broker 化**：若团队协作接远端（GitHub PR），按 openworker 边界收权——agent 只给 submission_id/branch/expected_head，URL/凭据/分支前缀进受信 shim（与团队工具 git 操作经统一 shim 的既有建议一致）；若维持纯本地，则至少把「CAS 快进 + 分叉拒绝 + 收据落盘」纪律写进负责人合并工具。
5. **（P2）状态 marker 幂等**：openworker 的 `.openworker/workspaces/<op>.json`（崩溃后不自动重放 `worktree add`）可补 `cleanup_stale` 的恢复语义边界。

### 5.3 不建议照搬

- **dsh 的「归档清理不受沙箱约束」**：以 UI 事件为信任锚放行破坏性操作；在 ava 的审批模型（确认面唯一到管家）下应走显式审批而非隐式授权。
- **openworker 的「agent 完全无本地写」**：适合远端 PR 流水线；ava 的主场景（本地会话内自愈式协作）保留 agent 本地 git 写 + fail-closed 更实用。

## 6. 证据索引

- dsh：`deepseek-harness/packages/experimental/worktree/{README.md,src/*.ts,tests/checkout-safety.spec.ts}`、`packages/experimental/tool-worktree/README.md`、`packages/experimental/sandbox-policy-git/README.md`、`.agents/notes/implemented/architecture/2026-11-18-linked-worktree-git-directory-grant.md`、`packages/session/working-directory/README.md`、`docs/subsystems/forge.md`、`packages/experimental/client-ui-forge/README.md`。
- openworker：`openworker/harness/git-broker/src/{lib.rs,process.rs,publication.rs}`、`runtime/src/{team_workspace.rs,team_workspace_defaults.rs,coding_handoff.rs}`、`runtime/src/coding_handoff/{git.rs,integrate.rs,publication.rs,transfer.rs,workflow.rs,config.rs}`、`runtime/src/coding/{git.rs,processes.rs,openshell_git.rs}`。
- ava：`ava/crates/ava-worktree/src/{manager.rs,git.rs,slug.rs,session.rs}`、[ava-worktree-design.md](../design/ava-worktree-design.md)、[subagent-worktree-isolation-design.md](../ava-server/solutions/subagent-worktree-isolation-design.md)。
