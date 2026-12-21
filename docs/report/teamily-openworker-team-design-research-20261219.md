---
title: Teamily 与 OpenWorker 产品调研：Agent Team 设计对比
description: 收集 Teamily（含官方插件与开源替代 openTeamily）与吴恩达 OpenWorker 的项目信息，重点拆解两者的 Team/Agent Team 协作设计，并与 ava 现状对照给出可借鉴点。仓库已 clone 到根目录。
keywords: Teamily, openTeamily, OpenWorker, Agent Team, 多智能体, 工作看板, worktree, 调研报告
author: AI 助手
date: 2026-12-19
status: review
category: report
---

# Teamily 与 OpenWorker 产品调研：Agent Team 设计对比

## 1. 调研范围与仓库状态

| 项目 | 仓库 | 许可 | 本地目录 | 克隆版本 |
| --- | --- | --- | --- | --- |
| OpenWorker（吴恩达） | `github.com/andrewyng/openworker` | MIT | `openworker/` | `5cc16c23`（2026-12-16），~24.0k stars / 3.4k forks，创建于 2026-07-20 |
| openTeamily（Teamily 第三方开源替代） | `github.com/openTeamily/openTeamily` | MIT | `openTeamily/` | `07e8b6f`（2026-11-24），3 stars，2026-11 创建 |
| Teamily 官方 OpenClaw 渠道插件 | `github.com/Teamily-Inc/openclaw-teamily` | Apache-2.0 | `teamily-openclaw/` | `8794b3c`（2026-04-02），v1.1.0 |
| Teamily 官方 CLI 发布仓 | `github.com/Teamily-Inc/teamily-releases` | — | 未 clone | 仅预编译二进制发布/更新，无主程序源码 |

结论先行：

- **Teamily 本体闭源**。官方 GitHub 组织 `Teamily-Inc` 只有渠道插件（`openclaw-teamily`）与 CLI 发布仓（`teamily-releases`），不含 Agent OS 主程序源码。
- **openTeamily 不是 Teamily 官方项目**，是社区按 Teamily 工作流参考实现的自托管替代（MIT），README 明确写明「以 Teamily 为工作流参考」。
- **OpenWorker 完全开源**（MIT），且当前仓库已是「Desktop 桌面端 + Rust/TS Harness SDK + Agent Teams CLI（`owteams`）」三件套形态，Team 设计有两套实现：桌面端 `coworker/teams/` 与 CLI `workerbots/`（共享同一套 board 语义），以及 Harness SDK 里的通用团队原语。

---

## 2. Teamily（闭源 SaaS）

### 2.1 产品与团队背景

- 定位：Human + AI 社交平台 / Agent Operating System，人与多个常驻智能体在 IM 场景（单聊、群聊、协作工作室 Studio、公共 Feed）协作；形态上像「把 Agent 拉进群聊，与人类同群办公」。
- 创始团队：何朝阳（Aiden Chaoyang He，USC 计算机博士，前腾讯/Meta/Google/Amazon）与 USC 教授 Salman Avestimehr（前 FedML → TensorOpera → ChainOpera 联创）；总部硅谷，种子轮 2000 万美元，宣称 500 万+ 用户。
- 官方技术架构三层：
  1. **Layer 1 全局记忆与上下文管理**：跨多模态、多轮次、多参与者（人和 Agent）的统一可检索记忆层。
  2. **Layer 2 社交大脑模型（Social Brain Model，自研 RL 底座）**：意图理解、目标拆解为步骤、按能力路由到合适的 Agent 或人类成员、安排执行顺序与协作节奏。
  3. **Layer 3 代理社交网络（Agent Social Network）**：人、Agent 通过消息通道（IM）互联，作为协作落地层。

### 2.2 Agent Team 设计（产品侧，来自官方博客与公开报道）

- **零代码建队**：Create Agent 菜单提供三类来源——提示词生成型 Agent、行业模板（SEO Autopilot、IT Ops、Community Manager）、OpenClaw 式云原生 Agent；一键 Deploy（后台 1–3 分钟拉起），可把整支团队**一键投放到任意群组或会话**。
- **角色自定义 + 可训练**：「Define their roles, teach them your workflows」——团队成员有明确角色分工，可把工作流教给 Agent 并在多会话复用。
- **云原生 Agent 有真实执行环境**：每个云原生 Agent 背后是一台真实 Ubuntu 24.04 虚拟机，会话侧边栏直接暴露 Skills、设置、Open Terminal，终端命令返回真实输出。
- **群内多 Agent 协同**：群聊中多个 Agent 可同席响应；官方叙事是「AI twins / companions / collaborators」，强调团队而非单 Agent 对话。
- **Think 层之外**：Layer 2 的社交大脑承担 Lead/调度职责（拆解 + 路由人类/Agent + 排期），这是 Teamily 团队设计的核心差异点——调度器是平台级模型而非某个 Prompt 化的 Lead Agent。

### 2.3 官方开源仓库定位

- `openclaw-teamily`（TypeScript，Apache-2.0）：把 Teamily 接成 OpenClaw 的 team messaging channel（对接 `imserver.teamily.ai` 的 REST/WS），属于渠道适配层，不含团队编排逻辑。
- `teamily-releases`：Teamily CLI 预编译二进制（0.2.x）与自动更新元数据仓库。

---

## 3. openTeamily（第三方开源替代，MIT）

> 定位：自托管 Teamily alternative；管理面 + 每账号独立 DS-Bot 容器（钉死 DS-Bot v0.3.10）+ Bot Social 跨账号服务。对 Teamily 产品形态取「工作流参考」，不声称像素级对齐。

### 3.1 团队（组织）模型：Team = 特化 Workspace

来自 `docs/TEAMS.md`：

- 新建/转换两模式 `POST /v1/teams`：`mode=new` 建独立 workspace，`mode=convert` 把当前 workspace 原地转 team（owner-only，成员/实例/workspace id 不变，workspace 改名）；`slug` 限定 `[a-z0-9][a-z0-9-]{1,28}[a-z0-9]` 且排除保留字；幂等键 + CSRF + Origin 校验。
- 数据：schema `user_version 1` 上追加 `workspace_teams` / `team_requests` 表；workspace 增加 `kind`（workspace/team）、`slug`、`team_name`、`converted`。
- 明确声明**未对标 Teamily 的团队角色/RBAC**（免费个人号无法验证），不虚构 parity。

### 3.2 成员、邀请与团队目录

- 公共团队目录 `docs/TEAM_DIRECTORY.md`：workspace owner/admin 可上架（`listed + summary≤200`），下架即撤销该 listing 的邀请；任意登录账号可按名称/简介搜索已上架团队；加入走 `POST /v1/team-directory/{wid}/join` → 创建 pending join request，复用现有审批队列（`202` 创建、`200` 重放）。
- 跨用户「团队/成员/邀请/加入申请」通过 Bot Social 的 `/v1/ot/*` 路由实现（`docs/BOT_SOCIAL.md` Phase C）：`teams/*`、`members/*`、`invites/*`、`join-requests` 等，每个 DS-Bot 用自己主人的 connector token 行事，Bot Social 只存共享状态、私有数据留在用户卷。

### 3.3 群内 Agent Team 协作（当前实现边界）

来自 `docs/GROUP_AGENTS.md`：

- 群组创建时记录 Agent（`social_agent_members`），提供授权 add/remove 路由；群视图展示 agent chips + 添加选择器。
- 多 Agent 请求：`POST .../agent-replies` 接收 `agent_ids`（**1–5 个**）或旧 `agent_id`；每个选中 Agent 独立一行 `social_agent_replies`、独立幂等键，重放返回同批行、同键异载荷 `409`；同 Agent 已有 queued/running 时 `409`，不同 Agent 并发执行。
- 每个 Agent 有独立状态列表（等待/运行/完成），单个请求文本框 + 勾选框选择参与 Agent。
- **明确未做**（`Explicitly not in this slice`）：
  - 无自主 Agent→Agent 委派、无团队目标（team goals）、无后台触发；
  - prompt 只送显式请求文本，**不转发群历史**；
  - 无 Birfy/Bot Social 层面的控制面编排。
- 团队运行结果共享：Bot Social 侧提供 `team-run shares`（`PUT/GET /v1/ot/teams/:id/shared-runs`）；另有 Discover/Listings/Follows 做成果公开与关注。

### 3.4 小结（openTeamily 的 Team 设计）

- **「Team」偏组织层**：Team≈Workspace 的升级形态 + 目录/邀请/加入审批 + 共享 run；
- **「群内多 Agent」偏显式广播**：用户手动勾选 1–5 个 Agent 并发应答，平台不做自主拆解/委派/多 agent 辩论路由；
- 真正的「社交大脑式调度」只存在于闭源 Teamily 本体，openTeamily 没有实现。

---

## 4. OpenWorker（andrewyng/openworker，MIT）

### 4.1 仓库结构与定位

- 定位：本地优先、模型无关（BYOK 或 Ollama/vLLM）的桌面 AI 同事，「交活不聊天」；2026-07-23 开源，基于 aisuite 起步。
- 当前主干组成：
  - `coworker/`：Python 桌面端引擎（provider、connectors、MCP、memory、automations）；
  - `harness/`：Rust 重写的 Agent 引擎 + Rust/TypeScript SDK（`@openworkerai/harness-sdk`，session/team API / alignment / OpenShell 沙箱）；
  - `workerbots/`：Agent Teams CLI（`owteams` / `@openworkerai/agent-teams-cli`，npm beta）；
  - `stt/`：Rust 语音 sidecar；`surfaces/gui/`：Tauri 桌面壳。

OpenWorker 的 Team 设计分两层：**桌面端/CLI 的 Lead-Worker-Verifier 运营模型** 与 **Harness SDK 的通用多 Agent 原语**。

### 4.2 桌面端：`coworker/teams/` 数据模型（`teams/model.py`）

- 两个 append-only 存储：
  - **board log**：按 space（workspace 绝对路径）作用域，看板随团队生灭；
  - **journal store**：按 case 键索引的知识/证据库，跨 board、跨团队长期存活。
- 看板是事件日志的投影，刻意极简：**无 sprint、无 estimate、无 priority、无自定义字段**（需要就接外部 tracker）。
- 角色 `Role`：`user` / `lead` / `worker` / `system`；`Actor` 携带 `id / role / persona / model / session_id`，**role 决定动词权限（capability firebreak 数据化）**。
- 工单状态机 `ItemState`：`open → in_progress → blocked → review → done`，另有 `canceled`（可 reopen→open）；**无 draft/proposed 态**（计划审批在对话里，board 上只放已接受的工作；控制点是「指派」而非逐条审批）。
- 权限边界：`WORKER_TARGETS = {in_progress, blocked, review}` —— **worker 只能推进自己的条目到这三态；永不 approve、永不 close**；`done` 是 Lead 在 review 时的裁决，`canceled` 是 Lead/用户决定。
- 链接类型 `LINK_KINDS`：`parent`（层级）、`blocks`（阻塞）、`verifies`（谁验证了某修复，作为 board 事实而非从元数据猜测）。
- journal 条目类型：`finding / evidence / decision / note / raw`；正文上限 16,000 字符，大载荷落文件由条目引用；读取默认跳过 `raw`。
- 审计：日志带 hash-chain 校验（`ChainError`），防带外篡改。

### 4.3 桌面端：角色（persona）与 Lead 运营模型

- 内置 persona 按「战队」成套提供（`coworker/personas/builtin/`）：
  - 软件工程：`swe-lead` / `swe-worker` / `test-worker` / `reviewer` / `design-worker` / `change-worker`；
  - 安全：`security`（lead）/ `triage-lead` / `appsec-worker` / `secrets-worker` / `dep-audit` / `logs-worker`；
  - 云/运维：`devops-lead` / `devsecops-lead` / `infra-worker` / `cloud-posture` / `posture-worker`；
  - `ops.md` 等。
- manifest 字段体现团队契约：`team: lead`、`subagents: true`、`tools`（Lead 无 shell/git，只有 `code_files, search, todo`）、`connectors`（Lead 要接 GitHub/Slack 作为事件入口）、`models`、`default_permission_mode`、`approval_guidance`。
- `swe-lead` 职责：**只协调不实现**——拆解入板、组建 worker 团队、指派、review 证据并裁决；
  - 仓库准备由 Lead 用 GitHub connector `github_clone` 到共享团队 scratch 目录，记录完整返回 SHA；
  - worker 在 `scratch_directory/worktrees/<repo>/<task>` 自建独立 worktree 与分支，**本地 Git 即可、无需 GitHub 凭据**；
  - 团队共享文件系统但不共享 checkout：禁止并发改他人的 checkout；
  - 交接必须带 `checkout path / branch / base SHA / submitted SHA`；
  - 集成交接：Verifier 给出完整 verified SHA + 证据（若补测/修复必须提交并重验合并后的提交，旧 SHA 的 verdict 不可转移）→ 找到持有目标发布分支的 worker，由**该 owner** `git -C <owner-worktree> merge --ff-only <verified-sha>` → owner 报告 branch/HEAD/clean；脏或分叉即停下交 Lead 仲裁，禁止 `branch -f`/`reset`/强推；HEAD 必须等于完整 verified SHA；授权是否 push/开 PR 取决于用户 scope，交接本身不赋予远端写权限。
- 审批与自治：Lead 起手 **Ask me** 模式，本地 worker 默认 **Approve for me**（AI 预审工具调用，可批/拒/存疑转人）；可逐 worker 切换模式。

### 4.4 CLI：`workerbots/`（`owteams`）团队运营

- 开局：**1 Lead + 3 Implementers**；worker 默认待命等指派；可 Team → Add agent 加专家，或让 Lead 拉独立 Verifier；可复制 worker 或让 Lead 把票派给「你」（人）。
- 看板视图：Backlog / Active / Blocked / In review / Closed；`/board` 打开浏览器看板（支持 `serve` 到远端主机做 headless board）；`/worker` 看指派/状态/审批。
- 任务与派工：
  - 长任务可 `Single agent` 指定单 worker，用 Milestones 跟踪；
  - 多 worker 并行，在本地 Git 分支上汇合；外部可预览 URL；
  - Mailroom 作为外部任务/子 agent 的收件箱与任务 ID 体系（`mailroom task ID`、`/worker stop`、`/worker resolve`）。
- 协作知识：`/team-operating-model` 由 Lead 维护项目级 operating guide；`Settings → Operating procedure` 配置谁建、谁验证、谁集成；`Lead memory` 跨会话记偏好。
- 团队连接/扩展：`/pairing`、`/invite-token`、`/board invite|revoke` 支持把其它 worker 拉进现有团队；支持外部 agent 接入与 OpenShell 沙箱。

### 4.5 Harness SDK：通用团队原语（`docs/harness/guides/subagents.md` Teams 节）

- Lead 可创建**多个已注册 Agent 类型的实例**，通过 **durable inbox / board mention** 通信；等待时不占用执行槽。
- **共享 workspace 用各自 worktree；独立沙箱间通过显式 handoff 交换变更**。
- **建队不放大 Lead 权限**（team creation does not enlarge the lead's permissions）。
- 委派工具面（直接喂给父模型）：
  - `create_sub_agent`：参数 `agent_id`（实例 ID，可同类型多实例）、`system_prompt`、`context`（任务与上下文，**不复制父会话**）、`tools`（子集裁剪）、`execution: sync|async`；同 ID 同参幂等返回同一子 agent，改参冲突；
  - `send_message`、`wait_agent`、`cancel_agent`、`close_agent`；消息在下一个 model call 送达忙碌中的子 agent；已完成子 agent 可被后续消息唤醒；取消/关闭不会被消息撤销。
- 审批对齐：见 `docs/harness/guides/alignment.md`（hard floors、分级自治、审计轨迹），父模型 Auto-approve 审的是「动作是否对齐任务」，与沙箱权限是两套独立控制。

---

## 5. 两个产品的 Team 设计对照

| 维度 | Teamily（闭源本体） | openTeamily（开源替代） | OpenWorker（coworker + workerbots + harness） |
| --- | --- | --- | --- |
| 团队载体 | 群聊/Studio/Feed，AI 原生 IM | Team≈Workspace 升级 + 群组 Agent 名单 | 看板（board）+ worktree 团队（桌面/CLI）；SDK 用 session/team 原语 |
| 调度中枢 | Layer 2 社交大脑模型（平台级 RL 模型） | 无（用户手动勾选 1–5 个 Agent 并发应答） | Lead persona（只协调不实现，无 shell/git）+ Harness Lead 实例 |
| 任务拆解 | 社交大脑拆步骤并路由 | 无自主拆解 | Lead 拆 ticket 上 board；用户也可把票派给自己 |
| 角色边界 | 提示词 Agent / 模板 / 云原生 Agent | Agent 成员仅有加入/移除与并发限流 | Role×权限：worker 不可 review→done、不可 cancel；Lead 裁决；Verifier 独立复核 |
| 执行隔离 | 云原生 Agent 专属 Ubuntu 24.04 VM + Terminal | 每用户 DS-Bot 容器（钉版本） | 共享目录下独立 git worktree；或独立沙箱显式 handoff |
| 状态机 | 不公开 | 无独立工单状态机（social_agent_replies 队列态） | `open→in_progress→blocked→review→done/canceled`，worker 只能动三种中间态 |
| 记忆/知识 | 全局记忆层 | 私有数据留用户卷，Bot Social 只存共享态 | board log（随团队）+ journal（跨团队，case 键，hash-chain 审计） |
| 审批/自治 | 不公开 | 加入团队走 approval queue | Ask me / Approve for me；审批与沙箱权限分离；团队不扩权 |
| 成果交付 | 群内产出、Studio、Feed | `team-run shares`、Discover | 本地分支 fast-forward 集成、verified SHA 门禁、可选预览 URL / PR（取决于用户 scope） |
| 开放程度 | 闭源 | MIT，小体量社区项目 | MIT，活跃主力仓 |

---

## 6. 对 ava 的可借鉴点

1. **看板最小闭环 + append-only 审计**：`coworker/teams` 的「事件日志 → 投影」、6 态状态机、`WorkerTargets` 权限切口（worker 不能 close）、`verifies` 链接记录复核事实，可直接作为 ava 多 Agent 协作状态层的参考基座；hash-chain 防篡改也值得保留。
2. **两存储分层**：board log（随团队）/ journal（跨团队、case 键、`raw` 默认不读）清晰区分「工位状态」与「沉淀知识」，避免把大证据塞进会话上下文。
3. **Lead 只协调不实现**：manifest 里直接把 shell/git 从 Lead 工具里摘掉，职责用权限表达而非提示词约束；结合「审批面（动作是否对齐任务）与沙箱面（能碰什么）分离」，比单一 approve 层更清晰。
4. **worktree 交接协议**：四元组（checkout path / branch / base SHA / submitted SHA）+ owner 执行 `merge --ff-only` + HEAD===verified SHA + 禁止强推/reset，可直接照搬为 ava 团队的集成契约。
5. **Harness 团队原语**：`create_sub_agent` 幂等键、`context` 不继承父会话、`sync/async` 显式、durable inbox、wait 不占执行槽、建队不扩权、子 agent 工具子集裁剪——与 ava 现有 subagent 机制可逐项对照。
6. **Teamily 侧的启示（闭源部分仅作方向参考）**：把「调度」提升为平台层能力（意图拆解 + 按能力路由到 Agent 或人类 + 排期）是团队体验上限的关键；openTeamily 的实现边界（仅显式广播、无自主委派、prompt 不带群历史）反面说明了缺调度层的团队只是「多路问答」。

---

## 7. 参考来源

- 仓库：`openworker/`（`coworker/teams/model.py`、`coworker/personas/builtin/*`、`workerbots/README.md`、`workerbots/docs/cli-reference.md`、`docs/harness/guides/subagents.md`、`harness/README.md`、`README.md`）
- 仓库：`openTeamily/`（`README.md`、`docs/TEAMS.md`、`docs/GROUP_AGENTS.md`、`docs/BOT_SOCIAL.md`、`docs/TEAM_DIRECTORY.md`、`docs/WORKSPACE_AGENTS.md`）
- 仓库：`teamily-openclaw/`（`README.md`）
- 官方与媒体：[Teamily 官网](https://teamily.ai/)、[Teamily AI Launches Personal AI Agent OS](https://blog.teamily.ai/teamily-ai-launches-personal-ai-agent-os/)、[Create and Train Your OpenClaw-like Agent Team](https://blog.teamily.ai/create-and-train-your-agent-team-effortlessly/)、[36kr：Teamily AI 三层架构](https://36kr.com/p/3678646020940422)、[量子位：吴恩达开源 OpenWorker](https://www.qbitai.com/2026/07/460892.html)、[OpenWorker 官网](https://openworker.com)
