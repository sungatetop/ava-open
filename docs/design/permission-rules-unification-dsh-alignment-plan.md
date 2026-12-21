---
title: 权限规则体系统一与 dsh 对齐实施方案
description: 依据 dsh 权限机制（sandbox × approval × pre-execute 水位）核对 ava 两套规则系统的冗余，给出「删除内核孤儿规则引擎、模型上移共享、求值收敛为单调收紧监听器」的分阶段实施方案与验证方式。
keywords: 权限规则, RuleEngine, PermissionRule, 审批, sandbox, preset, dsh 对齐, ADR
author: AI 助手
date: 2026-12-20
status: review
category: design
---

# 权限规则体系统一与 dsh 对齐实施方案

本文回答两个问题：**dsh 到底怎么处理工具级权限规则**，以及在此基准下 ava 的 `ava_harness::tools::rules` 与 `ava_server::sessions::rules` 应如何收敛。事实依据为 2026-12-19 代码核对（[工具系统代码核对报告](file:///c:/workspace/SuperAI4/ava/docs/report/tool-system-code-verification-20261219.md)）与 dsh 源码调研。

## 1. 结论摘要

| 编号 | 结论 |
|---|---|
| C1 | **dsh 没有规则引擎**：无 `Rule`/`RuleSet`/matcher、无 `"allow:Bash(git:*)"` 字符串语法、无 `permissions.allow/deny` 导入。授权 = `sandbox mode` × `approval policy` × 逐调用 `tools/pre-execute` waterfall（+ 只能收紧的 guard）。 |
| C2 | ava 的两套规则系统冗余成立：匹配原语已共享，规则模型与求值重复。**应删除 `ava-harness` 侧的 `RuleEngine`/`PermissionRule`/`RuleMatch`/`RuleBehavior`**，保留 server 侧模型并上移共享。 |
| C3 | 对齐 dsh 的关键不在「取消规则表」，而在 **①求值位置**（把规则表降级为 pre-execute 水位的一个监听器，内核不持有）、**②收紧方向**（deny > ask > allow，且自动化只能降级）、**③档位语义**（档位 = sandbox × approval 的具名预设，`Custom` 是派生值）。 |

决策已固化：[ADR-001 权限规则模型单一化](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-001-permission-rules-single-model.md)。本文承担实施细节，ADR 承担决策与否决理由；两者冲突时以 ADR 为准。

## 2. dsh 如何处理工具规则

### 2.1 三控制项 + 一个扩展点

| 控制项 | 位置 | 值域 | 作用 |
|---|---|---|---|
| 沙箱模式 | `packages/sandbox/sandbox/src/index.ts:40` | `read-only` / `workspace-write` / `danger-full-access` | 在操作系统层限定文件与命令作用域，越界需逐次升级审批 |
| 审批策略 | `packages/interaction/user-approval/src/index.ts:69` | `ask` / `never` | 决定 `ask` 请求是否进入应答者链；`never` 直接确定性拒绝 |
| 逐调用判定 | `packages/core/tools/src/events.ts:18` | waterfall → `PreToolDecision` | 唯一可编程的授权点，插件以监听器身份裁决 |
| 工具守卫 | `packages/core/tools/src/contracts.ts:517` | `string \| ToolGuardDenial \| undefined` | **单调收紧**：只能拒绝，且只在已 `allow` 后才执行 |

决策值域四态（`packages/core/tools/src/contracts.ts:481-485`）：

```ts
export type PreToolDecision =
  | { kind: 'allow' }
  | { kind: 'deny'; reason: string; info?: ToolErrorInfo }
  | { kind: 'cancel' }
  | { kind: 'ask'; reason?: string; displayReason?: {...} }
```

固定判定链（`packages/core/tools/src/pipeline.ts:315-328`）：`tools/pre-execute` → 若 `ask` 则 `approval.request` → **仅当 `allow` 才跑 `checkGuards`** → `tools/execute` waterfall → 分发。

### 2.2 审批是一次性的，没有「永远允许」

- `ApprovalOutcome = 'allowed-once' | 'rejected' | 'cancelled' | 'unavailable'`（`user-approval/src/types.ts:32`），**只有 `allowed-once` 放行且不落盘**。
- 无应答者、应答者抛错、返回非词表值 → 一律 `unavailable`，调用方 fail closed。
- 全仓无 `always allow` / `don't ask again` / `pre-approve` 的工具维度实现（仅 CUA 按应用身份有持久授权，`computer-use/cua/src/permission-store.ts:69`）。
- 替代手段：用沙箱能力**预先**收窄作用域，让大多数操作根本不需要问；越界时逐次升级审批（`sandbox/sandbox/src/escalation.ts`）。

### 2.3 preset = (sandbox, approval) 二元组

`permission-presets/src/index.ts:200-217`：`PresetSpec = { sandbox, approval, name?, description? }`；内建 `workspace-write → (workspace-write, ask)`、`danger-full-access → (danger-full-access, never)`。

- `custom` 是**派生值**：任何预设都匹配不上时读取侧返回 `'custom'`，它不能作为切换目标、不进事件 payload（`index.ts:344`、`:432-453`）。
- `auto` 由 Auto review 集成在自身 effect 生命周期内 `registerAuto(admit)` 发布，dispose 即消失。
- 持久化的是**预设表 + 默认预设名**（`settings.yaml`），不是规则列表（`settings/settings/src/index.ts:243`、`permission-presets/src/index.ts:200-217`）。

### 2.4 求值顺序是「注册顺序」，不是「deny 优先」

waterfall 首个不调 `next()` 的监听者生效；Auto review 用 `{ prepend: true }` 抢首位（`experimental/auto-review/src/index.ts:779-785`），且**只在下游已 `allow` 时才可能改为 `ask`/`deny`**——自身绝不授予放行。

### 2.5 没有 matcher 层，也不导入 Claude Code 的 permissions

- 无工具名通配 / 命令模式 / 路径 glob 的统一匹配设施；匹配职责下放给各插件监听器自行实现。
- Claude Code 兼容层只导入 `mcpServers`（`experimental/client-ui-connectors/src/import/claude-code.ts:46-62`），其 mod 的 hook 映射到 `tools/pre-execute`（`experimental/claude-code-mods/README.md:4`），**不翻译 `permissions.allow/deny`**。

### 2.6 子代理权限隔离

scope 链过滤监听者（`core/scope/src/index.ts:137`）+ `toolFilter` 收窄工具面（`subagent/subagent/src/child-agent.ts:153/213`）+ **子会话审批策略固定 `never`**（`:223-249`）+ 应答者按 `ownsAgent` 路由（`sdk/server/src/server.ts:182-183`）。

## 3. ava 现状

| | `ava_harness::tools::rules`（A） | `ava_server::sessions::rules`（B） |
|---|---|---|
| 消费者 | 仅 `ava-cli`（`main.rs:101`、`:560-561`、`:117`） | `sessions/mode/{state,registry,engine}.rs`、`routes/sessions.rs:695`、`bridges/approval_tests.rs`、`subagent/host_tests.rs` |
| 模型 | `PermissionRule{behavior, matcher(flatten), source}` + `RuleMatch{ToolName/Command/Path}` | `Rule{tool, pattern: Option<Pattern>}` + `Pattern{Command/Path}` + `SessionRuleSet{rules, risk_overrides}` |
| 行为 | `Allow/Ask/Deny` | `Allow/Deny` |
| 求值 | 逆序取首个命中（顺序敏感） | `deny_hit` → `allow_hit`（顺序无关） |
| 持久化 | 无（`--permission-rules` 字符串） | `<workspace>/.ava/permission-rules.json` + REST 写入 |
| 匹配原语 | 提供 `command_matches` / `glob_matches` | **反向 import 复用它**（`rules.rs:13`） |

档位求值（`ava-server/src/sessions/mode/engine.rs:151-200`）：`WorkflowState::Plan` 硬门禁 → `deny_hit` → `allow_hit` → shell 只读特判 → 档位（Full/Auto/Custom/Manual，`Custom` 读 `risk_overrides`）。

## 4. 差异矩阵

| 维度 | dsh | ava | 对齐动作 |
|---|---|---|---|
| 判定形态 | 三控制项正交 + waterfall | 档位 + 持久规则表 + 常驻授权 + 会话托管 | 档位重构述为 preset 语义；规则表降级为监听器输入（D5/D2） |
| matcher 层 | 无 | 有统一 `command/glob` | **保留**（超出 dsh 的能力，非差距） |
| 求值优先级 | 注册顺序（prepend 抢位） | 顺序敏感（CLI）/ deny 优先（server） | 统一为 `deny > ask > allow`（D4） |
| 记忆性 | 仅 CUA 按应用 | 规则落盘 + 常驻授权 | 保留，需在 ADR 写明理由（D6） |
| 收紧方向 | 类型级强制（guard 仅 allow 后跑、auto-review 只降级） | 靠规则顺序与档位约束 | 提为显式不变式 + 类型约束（D4） |
| 内核持有 | 不持有策略 | harness 持有 `RuleEngine`（孤儿） | 删除（D1） |
| 档位/预设 | preset 表可配置，`custom` 派生 | 档位枚举，无「预设表」概念 | 档位 → 预设（D5） |
| 子代理 | 审批固定 `never` | 子代理共用审批桥，走 `LoopHooks.before_tool_call` | 复核是否需要固定策略（D7，可选） |

## 5. 决策

### D1 删除内核孤儿规则引擎

移除 `ava-harness` 的 `RuleEngine`、`PermissionRule`、`RuleMatch`、`RuleBehavior`。理由：唯一生产消费者是 `ava-cli`；无持久化；pattern 类型靠字符串启发式猜测；而 server 侧已有 7 处消费 + REST 写入 + 已落盘用户数据。反向方案（删 server 留 harness）会把 IO 拖进内核（违反分层约束 §5.4）并使既有 `.ava/permission-rules.json` 全部失效，否决。

### D2 规则表不是内核概念，而是「pre-execute 水位的一个监听器」

求值入口收敛为一个函数：`evaluate(rules, tool, args) -> Option<RuleBehavior>`，只被策略层调用；内核 loop 不感知规则存在（现状已如此，需在文档与模块边界上固化）。对应 dsh 的 `tools/pre-execute` waterfall 监听器语义。

### D3 匹配原语留在内核，模型上移共享

- `command_matches` / `glob_matches` 保留在 harness（server 已依赖），模块改名 `tools/patterns.rs`，只留纯函数。
- server 的 `Rule` / `Pattern` / `RuleBehavior` 上移到 `ava-harness::tools::rules`，CLI 与 server 共用同一模型与同一 `evaluate`；`SessionRuleSet`（含 `risk_overrides`）与 `PermissionRuleStore`（IO 与 JSON 格式）留在 server。

### D4 求值优先级统一为 `deny > ask > allow`，收紧单向

- 与 Claude Code 的权限优先级一致，比 dsh 的「注册顺序」更确定；CLI 放弃「后加覆盖先加」的顺序语义（当前 `--permission-rules` 用法极少，行为变更需在发布说明标注）。
- `Ask` 从「CLI 私有」升为共享语义：server 增加 `ask_hit`，命中即 `needs_user`（落在 `deny_hit` 之后、`allow_hit` 之前），REST 写入侧允许 `ask`。
- 不变式：任何自动化（Auto review 等）只允许把 `Allow` 降级为 `Ask`/`Deny`，不得反向。以类型/构造函数表达（如仅提供 `Decision::tighten`），不做隐式约定。

### D5 档位重构述为 dsh 的预设语义

| ava 现状 | dsh 对应 | 重构述 |
|---|---|---|
| `Plan` 工作流门禁 | `sandbox=read-only` | 只读预设 |
| `Auto` 档 | `(workspace-write, ask)` | 工作区预设 |
| `Custom` 档（读 `risk_overrides`） | 派生 `custom` | 自定义预设（派生值，不可作为切换目标写入日志） |
| `Full` 档 | `(danger-full-access, never)` | 全权预设 |

P2 阶段只做**语义重述与命名对齐**（文档 + 对外字段），不引入 YAML 预设表，避免一次性扩大改动面。

### D6 保留持久规则与常驻授权，但写明与 dsh 的偏离理由

dsh 能「不记允许」是因为沙箱在 OS 层强制作用域；ava 的 sandbox 强制力尚不足以覆盖全部工具（Windows 侧差异更大），因此持久规则与常驻授权是**必要的补偿**。该偏离须在 ADR 中显式记录，并把「沙箱强制力补齐后再评估弱化持久规则」列为重新审视触发条件。

### D7（可选）子代理权限策略复核

dsh 子会话审批固定 `never`（无人可问即拒绝）。ava 子代理共用审批桥，行为取决于父会话档位。是否固定为「无 UI 应答者时 fail closed」需单独评估，本轮不改。

## 6. 目标形态

```
内核（ava-harness）
├── tools/patterns.rs      纯匹配原语：command_matches / glob_matches
└── tools/rules.rs         纯数据模型 + 求值：RuleBehavior{Allow,Ask,Deny} / Rule / Pattern
                           / Rule::parse / evaluate(rules, tool, args)   ← 无 IO、无 risk_overrides
策略层（ava-server）
├── sessions/rules.rs      SessionRuleSet{rules, risk_overrides} + PermissionRuleStore(JSON IO)
├── sessions/mode/engine   五步求值：Plan → deny_hit → ask_hit → allow_hit → shell 只读 → 档位
└── bridges/approval.rs    四闸门 + 单调收紧不变式
调用方（ava-cli）
└── 解析 --permission-rules → Vec<Rule> → evaluate → Decision 映射
```

## 7. 分阶段实施

### P0 消冗余（编译闭环，约 300 行 diff）

1. `ava-harness/src/tools/rules.rs` → 拆为 `patterns.rs`（原语）+ `rules.rs`（模型，取自 server 定义 + `Ask`）。
2. 删除 `RuleEngine`/`PermissionRule`/`RuleMatch`；`tools/mod.rs` 导出调整。
3. `ava-cli/src/main.rs`：`SessionPermissionEngine.rules` 改为 `Vec<Rule>`；`--permission-rules` 用 `Rule::parse` 解析（保留现有 `allow:Tool:pattern` 语法）。
4. `ava-server/src/sessions/rules.rs`：`Rule`/`Pattern` 改为 re-export harness 类型，`deny_hit`/`allow_hit` 委托 harness `evaluate`；JSON 格式**不变**（`kind`/`value` 无变化，只增 `ask` 值）。
5. 测试：`bridges/approval_tests.rs`、`subagent/host_tests.rs` 保持通过。

### P1 语义统一

1. server `engine.rs` 插入 `ask_hit`（位置：`deny_hit` 后、`allow_hit` 前）。
2. REST `routes/sessions.rs:695` 允许写入 `ask`。
3. `evaluate` 固定 `deny > ask > allow`，CLI 跟随；补单测覆盖「同时存在三条规则」时的优先级。
4. `risk_overrides` 明确归属策略层（不入 harness 模型）。

### P2 dsh 结构对齐

1. 档位/preset 语义重述（D5）：文档 + 对外字段注释；`Custom` 明确为派生值。
2. 单调收紧不变式落为类型约束（D4 后半），AutoReview 路径补测试证明不能放宽。
3. ADR 已固化：[ADR-001：权限规则模型单一化](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-001-permission-rules-single-model.md)（D1–D7 + 备选方案否决理由 + 验证方式）。实施时若与 ADR 不一致，须改代码或新写 ADR 显式推翻，不得沉默偏离。

### P3（暂不做）

YAML 预设表可配置化、子代理固定 `never`、沙箱强制力补齐后的持久规则弱化——均需独立 ADR。

## 8. 明确不做

- **不复制 dsh「无规则表」形态**：dsh 的替代品是 OS 级沙箱强制力，ava 当前不具备等价前提（D6）。
- **不引入 `"allow:Bash(git:*)"` 之外的第二种字符串语法**：Claude 风格的 `Tool(pattern)` 与 ava 现有 `allow:Tool:pattern` 保留其一即可，避免双语法解析。
- **不在 P0/P1 顺手改 `#[async_trait]`、`ava/docs/ava-tools/` 归档**：与本方案无关，避免单次变更超限。

## 9. 验证方式

| 项 | 方法 |
|---|---|
| 冗余已消除 | `rg "RuleEngine|PermissionRule|RuleMatch" ava/crates` 仅命中 harness 内的迁移残留 0 处 |
| 求值优先级 | 新增单测：同一工具同时命中 allow/ask/deny 时结果为 Deny；仅 allow+ask 时为 Ask |
| 落盘兼容 | 旧 `.ava/permission-rules.json`（含 `kind`/`value` 与 `behavior: allow/deny`）加载后行为不变 |
| 策略回归 | `cargo test -p ava-harness -p ava-server -p ava-cli` |
| CLI 行为 | 真实 API 冒烟：`--permission-rules deny:Bash:rm -rf*` 下该命令被拒，其余放行 |
| 收紧不变式 | AutoReview 用例：下游 `allow` 可降级、下游 `deny` 不可放宽 |

## 10. 风险

| 风险 | 应对 |
|---|---|
| CLI 求值从「顺序敏感」改为「deny 优先」导致既有配置语义变化 | 发布说明标注；`--permission-rules` 用法极少，且新语义更保守 |
| `Ask` 进入共享模型后被某消费方静默忽略 | server 侧必须有 `ask_hit` 分支（P1 第一项），否则视为未完成 |
| 模型上移触碰 harness 公共 API | 只上移纯数据与纯函数，`ava-harness` 不新增 IO 依赖（§5.4） |
| 与既有「双轴权限设计」文档冲突 | 实施后同步更新 [permission-two-axis-redesign.md](file:///c:/workspace/SuperAI4/ava/docs/ava-server/solutions/permission-two-axis-redesign.md) 的规则章节 |
