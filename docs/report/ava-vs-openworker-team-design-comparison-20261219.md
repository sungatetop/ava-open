---
title: OpenWorker Team 设计 vs ava 智能体团队：ava 应当学习的点
description: 以 OpenWorker（coworker teams / workerbots / harness SDK）的团队设计为参照，逐维度对照 ava agent_team 现状实现，给出按优先级排序的借鉴清单（角色权限数据化、团队证据账本、worktree 交接协议等），并明确 ava 已对齐或不需学习的点。
keywords: OpenWorker, agent team, 团队设计, 角色权限, worktree, 交接协议, 证据账本, 看板, ava, 对比分析
author: AI 助手
date: 2026-12-19
status: review
category: report
---

# OpenWorker Team 设计 vs ava 智能体团队：ava 应当学习的点

> 口径：OpenWorker 侧基于本地克隆仓 `openworker/`（commit `5cc16c23`，2026-12-16）源码实测；ava 侧基于 `ava/crates/ava-server/src/agent_team/` 源码与既有设计文档。前置调研见 [teamily-openworker-team-design-research-20261219.md](teamily-openworker-team-design-research-20261219.md)、[openworker-harness-module-structure-20261219.md](openworker-harness-module-structure-20261219.md)；平台分层对比（crate/工具系统）见 [ava-dsh-openworker-harness-layering-comparison-20261219.md](ava-dsh-openworker-harness-layering-comparison-20261219.md)，本文不重复该层。

## 0. 结论先行：最值得学的六件事

1. **把「角色 → 动词权限」做成数据**（P0）——ava 的 MemberRole 目前只约束编队与调度，不约束工具动词。
2. **补一层团队证据账本（journal）**（P0）——board 管状态、journal 管证据，跨团队长期存活；ava 的证据散在成员 transcript 里，随团队目录消亡。
3. **工程型协作引入 worktree 隔离 + 交接协议**（P0）——ava 成员共享同一 workdir 并行写文件，无隔离、无 git 集成。
4. **任务状态机补 `blocked` 态与 `verifies`/`blocks` 链接**（P1）——让依赖受阻与验证关系成为调度器可消费的一等事实。
5. **看板变更事件日志（append-only）**（P1）——ava 的 tasks.json 是全量重写 + CAS，历史不可追溯。
6. **成员级自治档位 + AI 预审（Approve for me）**（P1）——与「审批面唯一到管家」规划衔接。

以下第 3 节逐条给双侧证据，第 4 节列落地建议，第 5 节明确「ava 已对齐、不必学」的边界，防止盲目照搬。

## 1. 对比范围与材料

| 侧 | 材料 | 说明 |
| --- | --- | --- |
| OpenWorker | `openworker/coworker/teams/`（model.py / store.py / journal.py）、`coworker/personas/builtin/`、`workerbots/`（owteams CLI）、`harness/docs/harness/guides/subagents.md`、`harness/runtime/src/`（agent_team.rs 等） | 桌面端 Lead-Worker-Verifier 运营模型 + CLI 看板 + SDK 团队原语 |
| ava | `crates/ava-server/src/agent_team/`（model.rs / scheduler.rs / tools/ / store.rs / projection.rs）、`routes/agent_teams.rs`、`routes/butler.rs` | 黑板模型调度 + `.teams/<id>/` 状态文件 + 管家建团链路 |
| ava 设计 | [butler-agent-team-design.md](../ava-app/design/butler-agent-team-design.md)、[agent-team-model-and-workdir-refactor-plan.md](../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md)、[team-single-source-of-truth-design.md](../design/team-single-source-of-truth-design.md)、ADR-013/017/018 | 团队运行时形态、成员模型与 workdir 两态、建团消息流契约 |

## 2. 总览对照

| 维度 | OpenWorker | ava 现状 | 差距判断 |
| --- | --- | --- | --- |
| 团队载体 | board（事件日志投影）+ journal（证据库）双存储 | `.teams/<id>/tasks.json` / `consensus.json` 状态文件（全量重写 + revision CAS） | ava 缺证据层（P0-2） |
| 调度中枢 | lead persona 只协调不实现（无 shell/git）；workerbots 默认 1 Lead + 3 Implementers | scheduler 黑板轮转，成员为对等主智能体；butler 组队 | 形态不同但目标一致；ava 缺角色权限数据（P0-1） |
| 角色边界 | `WORKER_TARGETS` 数据化：worker 只能推进 in_progress/blocked/review，永不 approve/close | MemberRole 只约束编队校验与调度序；任一成员可建任务、指派任意成员、审核非己任务、定稿共识 | **最大差距**（P0-1） |
| 任务状态机 | `open→in_progress→blocked→review→done/canceled` 六态 + `parent/blocks/verifies` 链接 | `Todo→InProgress→Done` + ReviewStatus 独立字段；任务间无链接 | 补 blocked 与链接（P1-4） |
| 知识/记忆 | journal 按 case 键跨团队存活（findings/evidence/decision，16k 上限，大载荷落文件，raw 默认跳读） | 证据只在成员 transcript；`.teams/` 随团队消亡 | 补证据账本（P0-2） |
| 执行隔离 | 共享 scratch 目录 + 每任务独立 git worktree（本地 git 即可、无需远端凭据） | 成员共享 team workdir（teams_subdir / workspace_root 两态），无成员级隔离、无 git 集成 | 工程协作场景差距大（P0-3） |
| 交付集成 | 交接四元组（path/branch/base SHA/submitted SHA）+ owner `--ff-only` 合并 + verified SHA 不可转移 | deliverable 摘要泵入共享会话 + 画布；无 SHA/合并语义 | 工程协作场景差距大（P0-3） |
| 审批/自治 | Lead 起手 Ask me，worker 默认 Approve for me（AI 预审，存疑转人），可逐成员切换 | 成员后台长跑；审批卡统一到管家（规划中） | 补成员级档位与预审（P1-6） |
| 可审计性 | board/journal 均 hash-chain 校验（防带外篡改） | CAS 乐观锁 + transcript；board 无变更历史 | 补事件日志（P1-5） |
| 子代理原语 | `create_sub_agent` 幂等（同 id 同参返回同实例）、sync/async 显式、等待不占执行槽、context 不复制父会话 | swarm 子代理有 queue/await；团队调度为轮转，无 async 成员语义 | 低优先（P2-8） |

## 3. 差距分析（双侧证据）

### 3.1 角色 → 动词权限：ava 的角色是「描述」，OpenWorker 的角色是「权限」

**OpenWorker**：

- `WORKER_TARGETS = {in_progress, blocked, review}`——worker 只能把自己的条目推进到这三种中间态，**永不 approve、永不 close**；`done` 是 Lead 在 review 时的裁决（`openworker/coworker/teams/model.py:42`，状态转移门控在 `store.py:1276`）。
- persona manifest 把能力边界写成数据：`team: lead`、`tools:` 白名单（`swe-lead` 只有 `code_files, search, todo`，**无 shell/git**）、`connectors`、`default_permission_mode`、`approval_guidance`（`openworker/coworker/personas/builtin/`）。
- 即：Lead「只协调不实现」不是提示词约定，而是**工具面裁剪**——它物理上没有能干活的工具。

**ava**：

- `MemberRole`（Planner/Worker/Moderator/Participant/Observer）仅用于 `TeamMode` 编队校验（`crates/ava-server/src/agent_team/model.rs:33-61`）与 scheduler 轮转；成员工具面完全同构（`tools.rs` 的 build_registry 对所有成员一致，仅排除子代理委托工具）。
- 实测权限约束只有三条：任务创建时 assignee 必须在花名册内（`tools/task.rs:159-165`）、审核者不能审核自己负责的任务（`tools/task.rs:517-519`）、共识定稿仅校验 approved 状态（`tools/consensus.rs:212,259`）。
- 即：**任一 Worker 成员都能创建任务并指派 Planner、审核他人交付物、在 approved 态宣告共识定稿**。身份注入（服务端注入 `member_id`）防的是冒名，不防越权动词。

**差距本质**：ava 把「角色」当编排参数，OpenWorker 把「角色」当 capability firebreak。后者在多智能体长跑中显著降低「某个成员越权关闭别人的任务/替全队定稿」这类事故面。

### 3.2 双存储分层：board 管状态、journal 管证据

**OpenWorker**（`openworker/coworker/teams/journal.py:6,53,80-81,145`；model.py 的 journal 条目类型）：

- journal 与 board 分库：条目类型 `finding / evidence / decision / note / raw`；正文上限 16,000 字符，大载荷落文件由条目引用；默认读取跳过 `raw`。
- **按 case 键索引、跨 board、跨团队长期存活**——团队解散后，「为什么这么决策、证据是什么」还在。
- journal 也 hash 链校验，与 board 同级防篡改。

**ava**：

- `.teams/<teamId>/` 下只有 tasks.json / consensus.json / messages.jsonl 等状态文件（`agent_team/store.rs`），团队删除即消失。
- 决策依据与证据散落在成员会话 transcript 中，没有面向「任务/共识」的结构化归集；但ler 汇报、团队卡复盘都拿不到「这个共识凭什么 approved」的结构化证据。

**差距本质**：ava 的单源真值设计（[team-single-source-of-truth-design.md](../design/team-single-source-of-truth-design.md)）解决了「状态一致」，没解决「证据沉淀」。证据层是复盘、审计、跨团队复用的地基。

### 3.3 执行隔离与交接：ava 的并行成员共写一个目录

**OpenWorker**（`coworker/personas/builtin/` swe-lead/swe-worker/reviewer persona；`harness/runtime/src/coding_handoff/` 模块）：

- 团队共享文件系统但**不共享 checkout**：Lead 用 GitHub connector 把仓库 clone 到团队 scratch 目录；每个 worker 在 `scratch_directory/worktrees/<repo>/<task>` 自建 worktree 与分支，本地 git 即可、无需远端凭据；禁止并发改他人 checkout。
- 交接必须带四元组：`checkout path / branch / base SHA / submitted SHA`；Verifier 补测后给出完整 verified SHA（旧 SHA 的 verdict 不可转移）；集成由**持有目标分支的 owner** 执行 `git merge --ff-only <verified-sha>`，脏或分叉即停下交 Lead 仲裁，禁止 `branch -f` / `reset` / 强推。
- harness 侧对应实现为 `coding_handoff`（config/git/integrate/publication/transfer/workflow），并有独立 `git-broker` crate 兜底（禁止 agent 自带 URL/凭据/参数）。

**ava**：

- 成员并行共享同一 team workdir（`WorkdirMode::TeamsSubdir` / `WorkspaceRoot`，ADR-018；ADR-007 只解决**团队之间**的 workspace_root 运行互斥）。
- 团队内成员同时写文件没有任何隔离机制；团队工具面无 git 语义（任务交付物是文本摘要 + 可链接产物，非代码变更集）。

**差距本质**：讨论型模式（brainstorm/debate/meeting）不碰文件，无所谓；但 collaboration 模式跑工程任务时，ava 的并行成员在裸奔——改动互相覆盖、无法追溯谁改了什么、无法安全合入。

### 3.4 状态机与链接：blocked 与 verifies 缺位

**OpenWorker**：六态中 `blocked` 是一等公民（worker 可自行把任务标 blocked 并等待解除）；`LINK_KINDS = parent/blocks/verifies`（model.py:64）——`verifies` 显式记录「谁验证了哪个修复」，`blocks` 记录依赖阻塞，都是看板事实。

**ava**：`TeamTaskStatus` 只有 `Todo/InProgress/Done` + 独立 `ReviewStatus` 字段（model.rs）；没有 blocked 态（成员受阻只能口头宣告）；任务间无链接（`linked_todo` 只是 TODO 工具关联，非任务图）。

**差距本质**：scheduler 的黑板调度目前只看「就绪集」，无法消费「A 阻塞于 B」「C 的结论已验证过 B 的修复」这类结构化依赖——这正是多智能体调度最有价值的输入。

### 3.5 可追溯性：事件日志 vs 状态快照

**OpenWorker**：board 是 append-only 事件日志的投影（`coworker/teams/store.py:14` hash 链、`store.py:474` verify_chain）；任何状态变化都可重放、可审计、可归因（谁在何时把 #12 从 review 改成 done）。

**ava**：`mutate_tasks` 读-改-写全量 JSON + `revision` CAS（乐观锁）；一致性没问题，但**变更历史为零**——出问题时只能翻 transcript 猜。

### 3.6 审批自治：AI 预审层缺位

**OpenWorker**：Lead 起手 Ask me；本地 worker 默认 **Approve for me**——AI 预审每个工具调用，可批/拒/**存疑转人**；可逐成员切换模式（`approval_guidance` 写进 persona manifest）。

**ava**：成员长跑期间的审批统一收敛到管家审批卡（规划，[butler-agent-team-design.md](../ava-app/design/butler-agent-team-design.md) §3.1「确认面唯一」）。方向正确，但没有成员级自治档位与 AI 预审层——所有审批都涌向人类时，管家审批面会变成瓶颈。

### 3.7 Harness 原语（低优先）

OpenWorker SDK 的团队原语（`openworker/docs/harness/guides/subagents.md`）：`create_sub_agent` 同 id 同参幂等返回同一实例、改参冲突；`execution: sync|async` 显式；等待中的子代理**不占执行槽**；`context` 显式传入、不复制父会话；**建队不放大 Lead 权限**。ava 的 swarm 子代理与团队注册表（成员不得委托团队外 agent）已部分对齐最后一条；幂等与 async 等待语义可在 harness multi_agent 演进时再吸收。

## 4. ava 应当学习的点（按优先级）

### P0-1 角色权限矩阵数据化

- **学什么**：`MemberRole × 动作` 的权限矩阵做成数据（状态转移白名单 + 工具面裁剪），而非靠提示词与自觉。
- **落地**：
  1. 状态转移门控：Collaboration/LeaderDriven 模式下，非 reviewer/leader 不得把任务推到 Done、不得定稿共识（复用 `tools/task.rs` / `tools/consensus.rs` 现有校验点，把「审核者≠负责人」扩展为角色矩阵）；
  2. 工具面裁剪：`build_registry` 已按成员装配（子代理工具排除先例），增加按角色裁剪——如 Worker 不给 `ConsensusConclude`、Planner 不给写盘类工具（对齐 OpenWorker「Lead 无 shell」）。
- **影响面**：`agent_team/tools/`（门控）、`model.rs`（矩阵常量）、成员 system prompt（权限说明）；不触碰 harness 分层。
- **验证**：单测矩阵（worker 定稿被拒、leader 可定稿）；集成测试跑 collaboration 模式确认调度不因裁剪卡死。

### P0-2 团队证据账本（journal）

- **学什么**：board/journal 双层——任务状态之外，把 finding/evidence/decision 按 case（task/consensus id）结构化沉淀，跨团队存活。
- **落地**：`.teams/<teamId>/journal.jsonl`（append-only，条目带 type/author/refs/created_ms，大载荷落文件由条目引用）；成员工具面新增 `TeamJournalAppend`（唯一写入口），但ler 汇报与团队卡复盘读投影。与 ava 记忆模块的衔接：团队结论性 decision 可由管家择要写进项目 memory（复用 harness memory 现有能力），实现「跨团队存活」。
- **影响面**：`agent_team/store.rs`（新文件域）、`tools/`（新工具）、butler 汇报投影；先不做 hash 链（P1-5 一并评估）。
- **验证**：append-only 单测（CAS 不适用，直接追加）；管家汇报能引用 journal 条目。

### P0-3 工程协作 worktree 隔离 + 交接协议

- **学什么**：collaboration 模式跑代码任务时，成员各自在独立 git worktree 干活，交付走四元组交接 + owner `--ff-only` 合并。
- **落地**（建议先出设计文档再动代码，涉及面大）：
  1. 任务级 worktree：成员在 `<team-workdir>/.ava-worktrees/<taskId>/` 建独立 worktree（本地 git，无需远端凭据）；
  2. 交接四元组进 `TeamTask.deliverable`（path/branch/base SHA/submitted SHA）；审核工具校验 SHA 存在性与一致性；
  3. 合并纪律：由负责人（leader 或任务 owner）执行 `--ff-only`，冲突即停下仲裁；禁止强推；
  4. 与 ADR-007 互斥的关系：worktree 属团队内隔离，不改变团队间 workspace_root 互斥语义。
- **影响面**：团队工具面新增 git 操作（建议经统一 shim，对齐 workspace rules 对数据库/凭据的约束）；成员 system prompt 增加交接协议节。
- **验证**：两成员并行改同文件 → 各自 worktree 无冲突；交接合入后 HEAD 等于 verified SHA。
- **可复用资产**：[worktree-tool-analysis-report.md](worktree-tool-analysis-report.md)、[claude-code-worktree-analysis.md](claude-code-worktree-analysis.md) 已有 worktree 机制调研。

### P1-4 状态机补 blocked 与任务链接

- **学什么**：`blocked` 态（worker 可自标、可解除）+ `blocks`/`verifies` 链接（任务图）。
- **落地**：`TeamTaskStatus` 增 `Blocked`；`TeamTask` 增 `blocks: Vec<task_id>` / `verifies: Option<task_id>`；scheduler 调度输入消费 blocked（被阻塞成员降优先级/跳过轮转）。
- **影响面**：`model.rs`（状态枚举 + 链接字段）、`store.rs` 迁移（旧文件缺省值）、scheduler、任务卡前端展示。
- **验证**：blocked 成员不被排班；blocks 环检测（避免死锁图）。

### P1-5 看板变更事件日志

- **学什么**：board 变更 append-only 化，先落「事件流 + 投影」，hash 链可选。
- **落地**：`mutate_tasks` 成功后同步追加 `changes.jsonl`（who/when/from/to/summary）；团队卡与管家复盘读事件流。不替换 CAS（两者正交：CAS 管并发、事件流管历史）。
- **影响面**：`store.rs`；读路径可选投影。
- **验证**：构造并发变更，断言事件序与最终状态一致。

### P1-6 成员自治档位 + AI 预审

- **学什么**：每成员默认自治档位（Ask me / Approve for me），Approve for me = AI 预审工具调用，可批/拒/存疑转人；档位写进成员定义。
- **落地**：与管家「确认面唯一」衔接——存疑转人的审批统一进管家审批卡；AI 预审器放 server 装配层（复用现有 `ApprovalRequest` 契约），不进 harness。
- **影响面**：成员定义（AgentDefinition 增 autonomy 字段）、server 装配层预审器、butler 审批卡文案区分「AI 已预审」。
- **验证**：低风险工具调用被 AI 预审放行不产生审批卡；高风险调用进管家卡。

### P2-7 persona manifest 数据化 / P2-8 harness 原语

- **persona manifest**：智能体广场 AgentDefinition 增补团队语义字段（`team_role_affinity`：适合 lead/worker/verifier/reviewer；`approval_guidance`），供 butler 组队建议卡直接引用——让「组队建议」从模型自由发挥变成数据驱动选型。
- **harness 原语**：`create_sub_agent` 幂等、sync/async 显式、等待不占执行槽——待 harness multi_agent/swarm 演进时吸收，本轮不动。

## 5. ava 已对齐或不需学的（防照搬）

| OpenWorker 设计 | ava 现状 | 判断 |
| --- | --- | --- |
| 建队不放大 Lead 权限 | 成员不得委托团队外 agent（团队注册表显式排除） | 已对齐 |
| Actor 身份服务端注入 | `member_id` 服务端注入 + 成员 id 清洗去重（ADR-017） | 已对齐 |
| board 极简（无 sprint/estimate/priority） | TeamTask 极简（title/description/assignee/status/deliverable） | 已对齐，不必引入复杂字段 |
| board 按 space（workspace 路径）隔离 | ADR-007 团队间 workspace_root 运行互斥 + workdir 两态 | ava 更严格（运行时互斥 vs 仅存储隔离），不必退 |
| 团队语义内置 runtime（agent_team.rs ~70KB 胖进 runtime） | harness 不感知团队语义、团队收敛在 ava-server（分层约束） | 有意取舍，见分层对比报告 §1；学 OpenWorker 的**原语**而非**位置** |
| Lead-Worker-Verifier 工程战队为唯一形态 | 五种协作模式（brainstorm/debate/socratic/meeting/collaboration） | ava 讨论型模式是差异优势；角色权限纪律（P0-1）主要适用于 collaboration/LeaderDriven，不套用到讨论模式 |
| CAS 乐观锁 → 换成事件源 | ava 已有 CAS | 不必换；P1-5 的事件日志是**叠加**历史层，CAS 保留管并发 |

## 6. 建议落地顺序

1. **P0-1 角色权限矩阵**：改动最小（tools 门控 + 常量矩阵），直接堵事故面，先做。
2. **P0-2 证据账本**：纯增量（新文件域 + 新工具），为复盘与管家汇报供料，随后做。
3. **P1-4 / P1-5（状态机 + 事件日志）**：一次设计文档覆盖两者（都是 store/model 层演进），做之前出方案评审。
4. **P0-3 worktree 交接**：价值最高但涉及面最大（git 集成 + 新工具面 + prompt 协议），建议先出独立设计文档（引用既有 worktree 调研），与 P1 系列并行推进。
5. **P1-6 / P2**：跟管家审批面唯一化的节奏走。

> 本文为分析与调研结论（未形成取舍），不构成决策；任一条目进入实施前应按 [project_rules.md 第 10 节](../../../.trae/rules/project_rules.md) 补 ADR。

## 7. 参考

- OpenWorker 调研：[teamily-openworker-team-design-research-20261219.md](teamily-openworker-team-design-research-20261219.md)、[openworker-harness-module-structure-20261219.md](openworker-harness-module-structure-20261219.md)
- ava 现状：[butler-agent-team-design.md](../ava-app/design/butler-agent-team-design.md)、[agent-team-model-and-workdir-refactor-plan.md](../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md)、[team-single-source-of-truth-design.md](../design/team-single-source-of-truth-design.md)
- ava 决策：[ADR-013](../ava-app/decisions/adr-013-team-creation-message-flow-and-contract.md)、[ADR-017](../ava-app/decisions/adr-017-team-card-workspace-path-and-member-id-unique.md)、[ADR-018](../ava-app/decisions/adr-018-manual-team-creation-workdir-mode-choice.md)
- 代码：`crates/ava-server/src/agent_team/`（model.rs / tools.rs / tools/task.rs / tools/consensus.rs / store.rs / scheduler.rs）、`routes/agent_teams.rs`
- OpenWorker 源码：`openworker/coworker/teams/`（model.py / store.py / journal.py）、`openworker/coworker/personas/builtin/`、`openworker/docs/harness/guides/subagents.md`、`openworker/harness/runtime/src/coding_handoff/`
