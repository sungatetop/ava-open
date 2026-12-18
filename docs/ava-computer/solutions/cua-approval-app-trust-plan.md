---
title: 电脑操作审批降噪实现方案（应用级托管 + 会话能力授权）
description: 按 ADR-018 / ADR-019 拆分到文件的实现方案，含判定流水线、数据结构、每阶段改动清单、兼容处理与验证清单。
keywords: 实现方案, 审批降噪, 应用级托管, CuaApprovalTargets, 会话能力, reviewer 建议器, ApprovalCard
author: AI 助手
date: 2026-12-18
status: review
category: solutions
---

# 电脑操作审批降噪实现方案

配套决策：[ADR-018](../decisions/adr-018-app-level-trust-for-computer-ops.md)（粒度）、
[ADR-019](../decisions/adr-019-reviewer-advisory-on-card.md)（审核器降级）。本文只讲怎么落。

## 1. 目标与非目标

- 目标：连续桌面任务里，卡片数从「动作数」降到「应用数 + 最多 2 类能力」；已授权路径零审核延迟。
- 非目标：不改 `system_input_enabled` 前置开关（ADR-002）、不改 `always_tool` 不适用电脑类工具的结论（ADR-005）、
  不做敏感应用名单、不做动作级风险分级。

## 2. 判定流水线（改造后顺序）

```
before_tool_call
  └─ effective_metadata（D3 只读动作降级）
       └─ SessionPermissionEngine::evaluate        # 规则预检 → 档位
            ├─ allowed && !needs_user → 放行
            └─ needs_user
                 ├─ 档位 != Auto → 维持原逻辑（manual 逐次问 / full 放行 / custom 按规则）
                 ├─ CuaApprovalTargets::classify(tool, arguments)   # 新
                 │    ├─ None（非电脑类）→ 走原 pre_approved → reviewer → 卡片
                 │    ├─ ReadOnly          → 放行（D3 已在 metadata 层处理，双保险）
                 │    ├─ App{app_key}      → consent Allow ? 放行 : 弹应用卡(D4)
                 │    ├─ SystemInput       → 会话能力 SystemInput ? 放行 : 弹能力卡(D5)
                 │    └─ UnknownApp        → 会话能力 UnknownAppTarget ? 放行 : 弹托管卡(D6)
                 └─ 确定要弹卡 → reviewer 建议（≤5s）→ audit_asked → emit → approve
```

## 3. 数据结构与 API 变更（按文件）

### 3.1 `crates/ava-computer`

| 文件 | 变更 |
| --- | --- |
| 新增 `src/approval_targets.rs` | `pub enum CuaAskTarget { None, ReadOnly, App { identity: AppIdentity }, SystemInput, UnknownApp }`；`pub struct CuaApprovalTargets { state: Arc<UiState> }`，方法 `pub fn classify(&self, tool_name: &str, arguments: &Value) -> CuaAskTarget` |
| `src/lib.rs` | `ui_tools()` 改为 `ui_toolset(consent_gate) -> (Vec<Arc<dyn AgentTool>>, CuaApprovalTargets)`（同一 `Arc<UiState>` 构造，避免两份登记表）；非 Windows/macOS 返回空表 + 恒 `None` 的 resolver |
| `src/ui_state.rs` | 无需新增公开方法（`entry()` 已够用，resolver 在同 crate 内调用） |

分类规则表（`classify` 的判定依据）：

| 工具 | 条件 | `CuaAskTarget` |
| --- | --- | --- |
| `UiAction` | `app_id` 命中 / `ref` 的 `pid` 可归一为 `app_key` | `App{identity}` |
| `UiAction` | `ref` 不可解析或 `app_key == unknown` | `UnknownApp` |
| `computer` | `action ∈ {screenshot, wait, cursor_position}` | `ReadOnly` |
| `computer` | `action ∈ SYSTEM_INPUT_ACTIONS` 且 `window_title`/`app_id` 命中已登记应用 | `App{identity}` |
| `computer` | `action ∈ SYSTEM_INPUT_ACTIONS` 且无目标应用信息 | `SystemInput` |
| 其他 | — | `None` |

### 3.2 `crates/ava-harness`

| 文件 | 变更 |
| --- | --- |
| `src/tools/permission.rs` | `PermissionRequest` 增 `pub subject: Option<ApprovalSubject>`；`ApprovalSubject { kind, label, app_id, exe_path }`（通用结构，不带 ava-computer 依赖）。`/v1` 事件序列化自动带出 |

### 3.3 `crates/ava-server`

| 文件 | 变更 |
| --- | --- |
| `sessions/mode/types.rs` | 新增 `pub enum Capability { SystemInput, UnknownAppTarget }` |
| `sessions/mode/state.rs` | `SessionModeState` 增 `capabilities: Mutex<BTreeSet<Capability>>` + `grant_capability` / `has_capability` / `clear_capabilities`（内存态，不进 `permission-rules.json`） |
| `bridges/approval.rs` | ① `effective_metadata` 增 `computer` 只读动作降级；② `handle` 插入托管分支（读 `self.permissions.state.has_capability`）；③ `review_candidate` 改由浅到深——仅在确定弹卡时调用，结论写入 `subject`/`reason` 不再改变判定；④ `ApprovalBridge` 增 `Option<CuaApprovalTargets>` 字段与 `with_cua_targets()` |
| `approval/ws_approver.rs` | `pre_approved` 改为调用注入的 resolver 取 `app_key`（`app_id` 快路径 → `ref` → `window_title`），不再只看 `arguments["app_id"]`；`PendingEntry` 增 `app_key/exe_path`，`ReplyMatch` 对应暴露 |
| `approval/reviewer.rs` | 超时默认 `5_000ms`；`ReviewDecision::{Approve,Deny}` 语义改为建议项（新增 `suggest: Option<&'static str>`），失败/超时/解析失败返回 `Escalate` 且 `reason` 前缀 `AI 审核未完成：` |
| `routes/approval.rs` | 新增 decision：`session_app`（写 `ConsentScope::Session` 的应用级 Allow）、`session_capability`（body 带 `capability`，写进 `SessionModeState`）；两者均映射 `ApprovalOutcome::Once`；`always_app` 改用 `ReplyMatch.app_key`，支持只有 `ref` 的场景；`unknown` 依旧拒写 |
| `main.rs` / `sessions/handle_assembly.rs` | 装配 `ui_toolset` 并把 `CuaApprovalTargets` 注入 `ApprovalBridge` 与 `WsApprover` |

### 3.4 `ava-app`（前端）

| 文件 | 变更 |
| --- | --- |
| `src/types/engine.ts` | 镜像 `subject: { kind, label, app_id?, exe_path? }` 与 decision 新值 |
| `src/api/approvals.ts` | 回填 decision 类型扩展（`session_app` / `session_capability`） |
| `src/components/common/ApprovalCard.tsx` | 按 `subject.kind` 渲染选项：`app` → 允许本次 / 本会话允许此应用 / 总是允许此应用 / 拒绝；`system_input` → 允许本次 / 本会话允许键鼠接管 / 拒绝；`unknown_app` → 允许本次 / 本会话允许该目标 / 拒绝 |
| `src/store/appliers/approvalApplier.ts` | 入栈前按 `tool_call_id` 去重（幂等），收口仍靠 `approval_resolved` |
| `src/components/chat/MessageList.tsx` | `pendingApprovals` 的 `key` 改用 `tool_call_id`（现用数组下标） |

## 4. 分阶段落地（每阶段可独立评审与回滚）

1. **阶段 A｜目标识别贯通**（`ava-computer` + harness `subject` 字段 + 事件透传）：
   只做「能算出 app_key 并带进审批请求」，不改判定行为。验收：单测覆盖分类表；卡片能显示应用名。
2. **阶段 B｜托管判定生效**（bridge 分支 + `pre_approved` 用 resolver + 只读动作降级）：
   应用已授权时免批。验收：连续 10 次 `UiAction` 仅 1 张卡。
3. **阶段 C｜会话能力 + 新 decision + 卡片四选项**（`SessionModeState.capabilities`、路由、前端）：
   D5/D6 能力卡可授予并生效。验收：键鼠序列 1 张卡；unknown 1 张卡；新会话失效。
4. **阶段 D｜审核器降级**（ADR-019）：超时 5s、仅建议、失败照弹。验收：断网/关供应商仍 ≤5s 弹卡。

各阶段改动量估算：A ≈ 250 行、B ≈ 180 行、C ≈ 300 行、D ≈ 150 行（含测试），均低于单次 500 行门槛。

## 5. 兼容与迁移

- 旧客户端不认识 `subject` 字段：`skip_serializing_if = "Option::is_none"` + 前端按缺省渲染为普通卡片，不报错。
- 旧 decision 全部保留：`once` / `always_tool` / `always_command` / `always_app` 行为不变。
- `cua-consents.json` 结构不变，新增的 `Session` 作用域只在内存；`unknown` 依旧拒写。
- `ui_tools` 若存在其它调用方，保留为 `ui_toolset(...).0` 的薄包装一个版本周期，随后删除。

## 6. 验证

- 单测：`cargo test -p ava-computer`、`cargo test -p ava-server`、`cargo test -p ava-harness`；
  clippy：`cargo clippy -p ava-computer -p ava-server --all-targets`。
- 前端：`npx tsc --noEmit`；`npm run build`（`ava/ava-app`）。
- 冒烟（真实 API，边车 8765，`AVA_HOME=c:\workspace\SuperAI4\.ava-test`，local `Qwen3.8-27B`）：
  1. 记事本连续 10 次 `UiAction` → 1 张应用卡 → 选「本会话允许此应用」→ 零卡；
  2. `computer` 键鼠序列 → 1 张能力卡 → 零卡；
  3. `computer` 连续 `screenshot` → 零卡；
  4. 管理员权限进程 `UiAction` → 1 张 unknown 卡 → 零卡，且 `users/<uid>/cua-consents.json` 无 `unknown` 条目；
  5. 关闭供应商后触发一次 → ≤5s 弹卡且 reason 含「AI 审核未完成」；
  6. 新会话重复步骤 1 → 重新 1 张卡。
- 结果回写 `docs/ava-computer/reports/development-progress-20261218.md` 的「审批卡噪声」条目。

## 7. 风险与回滚

- 风险：应用授权爆炸半径变大（缓解：默认按钮文案突出「仅本会话」；`Always` 可在设置页撤销）；
  `unknown` 会话托管对高权限进程放行（缓解：不落盘 + 审计 `cua_kind`）；
  跨 crate API（`CuaApprovalTargets`）扩大公共表面（缓解：只暴露 `classify` 一个方法，构造经 `ui_toolset` 返回）。
- 回滚：阶段 B/C 均由 `ApprovalBridge::with_cua_targets` 的有无决定是否启用托管；
  去掉注入即回到逐动作审核，无需数据迁移（会话能力全在内存）。

## 8. 落地状态

四个阶段代码已全部实施（`cargo test -p ava-computer` 147 passed、`cargo test -p ava-harness` 全绿、
`cargo test -p ava-server --lib` 全绿、`npx tsc --noEmit` 通过），实施清单与验证结果见
[development-progress-20261218.md](../reports/development-progress-20261218.md) 的「审批卡降噪改造」一节。

尚未完成第 6 节的 6 条真实冒烟：当前环境到网关 `172.17.114.48` 不可达（`无法连接到远程服务器`），
网络恢复后按原清单回归；冒烟通过后再将 ADR-018 / ADR-019 状态由 `proposed` 转为 `accepted`。

实施中相对原方案的两处收敛（已在代码注释标注）：

1. 托管（应用授权 + 会话能力）**只在 `Auto` 档生效**：`ApprovalBridge::session_trusted` 与
   `pre_approved` 调用点都按档位收窄，避免 `Manual` 档因历史授权而静默放行。
2. `ui_tools` 未保留兼容包装：`ui_toolset` 是唯一入口，全仓调用方（`main.rs`）已同步，无需一个版本的过渡壳。
