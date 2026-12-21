---
title: ADR-001：权限规则模型单一化——内核只留纯数据模型与匹配原语，规则求值归会话策略层
description: 决定删除 ava-harness 中无人使用且与 server 重复的 RuleEngine/PermissionRule/RuleMatch，把 Rule/Pattern/RuleBehavior 上移为内核共享纯数据模型，求值优先级统一为 deny>ask>allow，并保留持久规则表作为与 dsh「无规则表」形态的有意偏离。
keywords: ADR, 权限规则, RuleEngine, PermissionRule, 审批, dsh 对齐, 单调收紧
author: AI 助手
date: 2026-12-20
status: accepted
category: decisions
---

# ADR-001：权限规则模型单一化

## 状态

已采纳（accepted）。生效范围：`ava-harness`（仅保留纯数据模型与匹配原语）、`ava-server`（持有持久化、`risk_overrides` 与五步求值）、`ava-cli`（改为共用模型与求值函数）。

落地载体：`ava-harness/src/tools/{patterns,rules}.rs`、`ava-server/src/sessions/{rules.rs,mode/engine.rs}`、`ava-cli/src/main.rs`。实施步骤见 [权限规则体系统一与 dsh 对齐实施方案](../design/permission-rules-unification-dsh-alignment-plan.md) §7（P0–P2）。

## 背景

**事实 1：存在两套同名不同义的规则系统，模型与求值重复。**

| | `ava_harness::tools::rules` | `ava_server::sessions::rules` |
|---|---|---|
| 消费者 | 仅 `ava-cli`（`main.rs:101`、`:560-561`、`:117`） | `sessions/mode/{state,registry,engine}.rs`、`routes/sessions.rs:695`、`bridges/approval_tests.rs`、`subagent/host_tests.rs` |
| 模型 | `PermissionRule{behavior, matcher(flatten), source}` + `RuleMatch{ToolName/Command/Path}` | `Rule{tool, pattern: Option<Pattern>}` + `Pattern{Command/Path}` + `SessionRuleSet{rules, risk_overrides}` |
| 行为 | `Allow/Ask/Deny` | `Allow/Deny` |
| 求值 | 逆序取首个命中（顺序敏感） | `deny_hit` → `allow_hit`（顺序无关） |
| 持久化 | 无（命令行字符串） | `<workspace>/.ava/permission-rules.json` + REST 写入 |
| 匹配原语 | 提供 `command_matches`/`glob_matches` | 反向 import 复用（`rules.rs:13`） |

**事实 2：匹配原语已单向共享，说明正确归属。** server 复用 harness 的原语，但 harness 的规则模型无人复用，成为孤儿。

**事实 3：dsh 没有规则引擎。** 授权由 `sandbox mode` × `approval policy` × 逐调用 `tools/pre-execute` waterfall（+ 只能拒绝且仅在 allow 后执行的 guard）组成；审批结果只有一次性 `allowed-once`，不落盘、无「永远允许」；`custom` 是派生预设值而非可写目标。证据见方案文档 §2。

**约束：** 内核不得承担策略与持久化（工作区规则 §5.4「harness 是边车纯内核、零业务依赖」）；既有 `.ava/permission-rules.json` 是已落盘用户数据，格式不可破坏。

## 决策

### D1 删除内核孤儿规则引擎

`ava-harness` 不再提供 `RuleEngine`、`PermissionRule`、`RuleMatch` 及其 `RuleBehavior`。删除后 `rg "RuleEngine|PermissionRule|RuleMatch" ava/crates` 必须零命中。

### D2 内核只保留纯数据模型与纯匹配原语

- `ava-harness/src/tools/patterns.rs`：仅 `command_matches` / `glob_matches` 两个纯函数。
- `ava-harness/src/tools/rules.rs`：`RuleBehavior{Allow,Ask,Deny}`、`Pattern{Command,Path}`、`Rule{tool, pattern, behavior}`、`Rule::matches`、`Rule::parse`、`evaluate(rules, tool, args) -> Option<RuleBehavior>`。
- 该模块**不得**出现文件 IO、`risk_overrides`、会话状态或持久化路径。

### D3 持久化与策略配置归会话策略层

`SessionRuleSet`（含 `risk_overrides`）与 `PermissionRuleStore`（`.ava/permission-rules.json` 的 load/save）留在 `ava-server`；JSON 结构不变，仅 `behavior` 值域增加 `ask`。

### D4 求值优先级统一为 `deny > ask > allow`

- 与规则声明顺序无关（取代 CLI 现有「后加覆盖先加」）。
- `Ask` 升为共享语义：server 必须实现 `ask_hit`，位置在 `deny_hit` 之后、`allow_hit` 之前，命中即 `needs_user`。
- REST 规则写入允许 `ask`；不存在「写入后被静默忽略」的行为。

### D5 收紧单向不变式

任何自动化裁决（Auto review 等）只允许把 `Allow` 降级为 `Ask` 或 `Deny`，不得把 `Ask`/`Deny` 提升为 `Allow`。该不变式须以类型或构造函数表达，并在测试中证明。

### D6 档位按 dsh 预设语义重述

`Plan` / `Auto` / `Custom` / `Full` 分别对应只读、工作区、自定义、全权预设；`Custom` 是**派生值**（由 `risk_overrides` 与规则表共同决定），不作为可写入的切换目标。本决策只重述语义与命名，不引入 YAML 预设表配置化。

### D7 保留持久规则与常驻授权，作为与 dsh 的有意偏离

dsh 能取消规则表，前提是沙箱在 OS 层具备强制作用域；ava 的沙箱强制力当前不足以覆盖全部工具（含 Windows 侧差异）。因此持久规则与常驻授权是必要补偿，不随「对齐 dsh」一并移除。

## 备选方案与否决理由

| 备选 | 内容 | 否决理由 |
|---|---|---|
| A | 保留 harness `RuleEngine`，删除 server 规则系统 | 会破坏已落盘 `.ava/permission-rules.json`（需数据迁移）；`risk_overrides`、REST 写入、7 处消费点需整体移植；且把 IO 拖进内核，违反分层约束 |
| B | 两套都保留，加一层适配/转换 | 冗余未消除，仍是两套求值语义（顺序敏感 vs deny 优先），bug 面持续存在 |
| C | 完全对齐 dsh：取消规则表，仅留 sandbox × approval | ava 缺 OS 级沙箱强制力这一前提，取消规则表等于直接削弱既有安全能力（见 D7） |
| D | 规则模型移入内核并成为唯一权威（含持久化） | 内核将承担策略与文件 IO，违反 §5.4；且内核需感知会话/工作区，破坏纯内核边界 |

## 后果

- **正面**：一处模型一处求值；`Ask` 不再是一侧私有的隐式语义；CLI 与 server 行为可相互对照；内核公共 API 面收窄（删除 4 个公开类型）。
- **负面**：CLI 求值从「顺序敏感」变为「deny 优先」，属行为变更，需在发布说明标注；`Rule`/`Pattern` 上移会触碰 `ava-harness` 公共 API（需在 `tools/mod.rs` 调整导出）。
- **不变**：`.ava/permission-rules.json` 既有文件继续可读；审批桥的四道闸门（`effective_metadata` 解包、CUA 只读降级、`pre_approved`、`session_trusted`）不因本决策改变。
- **待办**：`Custom` 档语义重述的对外字段命名（D6）与子代理审批策略（无应答者是否固定 fail closed）另案评估；追踪于方案文档 §7 P2/P3。
- **重新审视触发条件**：① ava 沙箱在三大平台具备与 dsh 等价的强制作用域；② 规则表使用率长期接近零；③ dsh 引入显式规则层。

## 验证方式

| 项 | 判定 |
|---|---|
| D1 落地 | `rg "RuleEngine\|PermissionRule\|RuleMatch" ava/crates` 零命中 |
| D2 边界 | `ava-harness/src/tools/rules.rs`、`patterns.rs` 内无 `std::fs`、无 `PathBuf` 持久化、无 `risk_overrides` |
| D3 兼容 | 旧格式规则文件（`behavior: allow/deny`、`kind: command/path`）加载后行为不变；新增 `ask` 可正确往返 |
| D4 优先级 | 单测：同一工具同时命中 allow+ask+deny → Deny；仅 allow+ask → Ask；仅 ask → `needs_user` |
| D5 单向 | 单测：AutoReview 路径下游 `allow` 可降级为 ask/deny，下游 `deny` 不可被放宽 |
| 回归 | `cargo test -p ava-harness -p ava-server -p ava-cli` 全通过 |
| CLI 冒烟 | 真实 API 调用下 `--permission-rules deny:Bash:rm -rf*` 使该命令被拒、其余放行 |
