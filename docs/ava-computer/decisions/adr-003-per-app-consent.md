---
title: ADR-003：每应用授权（per-app consent）以规范化 exe 路径为键，分 always/session 两档作用域
description: 决定为 CUA 语义与系统输入路径引入每应用授权存储 cua-consents.json，以规范化 exe 路径为身份键、allow/deny × session/always 四象限表达授权，并明确它不替代既有工具级审批而是叠加在应用维度上。
keywords: ADR, CUA, consent, 每应用授权, permission-store, UiAction, system_input
author: AI 助手
date: 2026-12-15
status: accepted
category: decisions
superseded-by: adr-005-always-app-scope.md（仅 D8 的副作用部分）；adr-018-app-level-trust-for-computer-ops.md（仅 D5/D6/D7 的「旁路」定位）
---

# ADR-003：每应用授权（per-app consent）

## 状态

已采纳（accepted）。生效范围：`ava-server`（consent 存储与 HTTP、审批免批钩子）、`ava-computer`（`UiAction`/`UiSnapshot`/`computer` 执行前校验）、`ava-app`（设置页撤销入口、审批卡「总是允许此应用」）。

落地分两步，均以本 ADR 为准：

- **P3a**：consent 存储 + 工具内 deny 硬拒绝 + 设置页撤销列表。
- **P3b**：`WsApprover::pre_approved` 接入 allow 免批 + 审批卡新增「总是允许此应用」。

> P3b 的落地前提（`UiAction` 需携带 `app_id`）见 [ADR-004](adr-004-uiaction-app-id-parameter.md)。

## 背景

- 现状只有**全局** `enabled` / `system_input_enabled` 两个开关（[computer_use.rs](../../../../ava/crates/ava-server/src/computer_use.rs)），无法表达"允许操作记事本，但不许碰浏览器"。
- 既有审批是**工具名维度**的会话常驻授权：[SessionGrants](../../../../ava/crates/ava-server/src/approval/grants.rs#L7-L10) 为 `{ tools: BTreeSet<String>, commands: BTreeSet<String> }`，`ApprovalOutcome`（[permission.rs](../../../../ava/crates/ava-harness/src/tools/permission.rs#L24-L29)）只有 `Once` / `AlwaysTool` / `AlwaysCommand` / `Deny`。用户一旦选"始终允许该工具"，**所有应用**的 `UiAction` 都免批，粒度过粗。
- dsh 以 `cua/src/permission-store.ts` + `cua/src/application-identity.ts` 实现应用级授权，支持会话级共享与撤销面板；本项目方案 [ava-cua-dsh-alignment-plan.md](../../design/ava-cua-dsh-alignment-plan.md#L62-L71) 将 P3 定义为该能力的对齐。
- P1 已提供应用身份来源：[app_discovery.rs](../../../../ava/crates/ava-computer/src/app_discovery.rs) 的 `derive_app_id(exe_path, fallback)` 与 `enumerate_app_windows()`。
- `UiAction` 的 ref 登记项含 `pid` 与 `window_title`（[ui_state.rs](../../../../ava/crates/ava-computer/src/ui_state.rs#L14-L30)），可经 pid 反查 exe 路径；`computer` 的键鼠 action 无目标窗口，无法归属应用。

## 决策

### D1

新增每应用授权存储 `cua-consents.json`，落**用户分区**（与 `computer-use-settings.json` 同目录、同一 `partition_read_path` / `write_partition_file` 通道）。结构：

```json
{ "version": 1, "apps": { "<app_key>": { "decision": "allow" | "deny", "scope": "always", "app_id": "notepad", "exe_path": "c:/windows/system32/notepad.exe", "updated_at": "2026-12-15T10:00:00Z" } } }
```

`session` 作用域**不落盘**，仅存进程内内存表（随进程退出失效，对齐"本会话"语义）。

### D2

身份键 `app_key` = 规范化 exe 路径：小写、`\` 全部替换为 `/`、去除首尾空白。**不使用** `app_id`（exe 文件名）作键：不同目录下的同名 exe 会互相冒用授权。`app_id` 与 `exe_path` 仅作为记录内的展示与审计字段。

### D3

exe 路径不可得时（`OpenProcess` / `QueryFullProcessImageNameW` 失败，如更高完整性级别进程），`app_key` 取 `"unknown"`，且 `"unknown"` **永不写入落盘存储**——每次都要重新审批，避免一次误放行覆盖所有不可识别进程。

### D4

判定四象限：`decision ∈ {allow, deny}` × `scope ∈ {session, always}`。`deny` 默认只写 `session`（拒绝本会话），`always` 的 `deny` 仅由用户在设置页显式添加。

### D5（P3a）

工具执行前的 consent 校验：

- `UiAction`：由 ref 登记项的 `pid` 经进程枚举反查 exe 路径 → `app_key`；命中 `deny`（任一 scope）→ 不执行，返回结构化错误 `APP_CONSENT_DENIED: ... 该应用已被拒绝授权`。
- `UiSnapshot`：目标来自 `app_id` 时同样解析；`desktop` 目标不做 consent 校验（无单一归属应用）。
- `computer`：键鼠 action 无目标窗口，**不做** consent 校验（仍由 `system_input_enabled` + 工具级审批把关）；`screenshot` 全屏同理。

### D6（P3a）

命中 `allow` 时**不改变**既有审批流程（P3a 阶段仍逐次审批）——consent 在 P3a 只承担"拒绝"与"可见性"，降低一次改动的风险面。

### D7（P3b）

`WsApprover::pre_approved` 扩展：从审批请求的 `arguments` 取 `app_id`（P1 新增参数），服务端反查窗口拿 exe 路径 → `app_key`，命中 `allow` 且 scope ≥ 当前会话 → 直接放行免审批。仅当 `app_id` 存在时生效；仅凭 `window_title` 的请求不享受免批（避免标题歧义导致越权放行）。

### D8（P3b）

审批卡新增第四个按钮「总是允许此应用」，回填 `decision = "always_app"`。服务端收到该值时写一条 `allow/always` consent 记录。当请求不含 `app_id` 时前端不显示该按钮。

> 原文还要求「同时按 `AlwaysTool` 落会话 grants」，该部分已由 [ADR-005](adr-005-always-app-scope.md) 推翻（会放大为全应用免批）。现行为：映射为 `Once` 放行本次调用。

### D9

设置页提供 consent 列表与撤销：`GET /v1/computer-use/consents` 返回落盘记录，`DELETE /v1/computer-use/consents/{app_key}` 删除单条，`DELETE /v1/computer-use/consents` 清空。撤销后工具立即恢复逐次审批（存储变更同步内存缓存）。

## 备选方案与否决理由

- **A. 以 `app_id`（exe 文件名）为身份键**：否决。`C:\Tools\app.exe` 与 `C:\Other\app.exe` 会共享授权，等于把"允许某应用"扩大为"允许任何同名程序"，是授权绕过面。
- **B. 扩展现有 `SessionGrants` 加 `apps` 字段，不新增存储文件**：否决。`SessionGrants` 生命周期与会话绑定，无法承载跨会话的 `always` 授权；且它目前由前端 `POST /v1/sessions/grants` 可写，混入应用授权会扩大该端点的权限面。
- **C. 在 `ApprovalOutcome` 新增 `AlwaysApp` 变体**：否决（本阶段）。该枚举属 `ava-harness` 公共契约，新增变体会让所有实现方强制处理，代价远大于收益；`always_app` 作为 HTTP 回填字符串 + 服务端副作用即可达成同样效果。
- **D. consent 校验放在 `UiSnapshot` 快照全量路径（含 desktop）**：否决。`desktop` 是多应用混合视图，无单一归属，强行校验会导致无法观测桌面；只在 `app_id` 定向时校验。
- **E. `deny` 也默认落 `always`**：否决。用户点"拒绝"多为一次性打断，默认永久封禁会让后续正常任务持续失败，且不易排查。

## 后果

- 正面：授权粒度从"工具"细化到"应用"，符合最小权限；`deny` 命中即短路，省掉一轮审批与一次真实操作；为 P3b 的"记住选择"提供存储基础。
- 负面：新增一份用户分区落盘文件与两条 HTTP 端点；`session` 作用域不跨进程（重启需重新授权，属预期）；`UiAction` 需多一次 pid → 进程枚举查询（仅在执行前一次，可接受）。
- 未覆盖：`computer` 键鼠与全屏截图仍无应用归属（D5 明确不做，属已知边界）；`unknown` 应用无法记住授权（D3）。
- 触发条件：若接入 AUMID（UWP 应用）或需要"应用 + 窗口"两级授权时，`app_key` 构成需重新评估，届时新写 ADR。

## 验证方式

- `cargo test -p ava-server`：consent store 读写（`always` 落盘、`session` 不落盘、`unknown` 不落盘、撤销后失效、旧/损坏文件降级为空表）。
- `cargo test -p ava-computer`：`app_key` 规范化（大小写、反斜杠、空白）、`deny` 命中返回 `APP_CONSENT_DENIED`、未命中与 `allow` 不改变原有行为。
- 冒烟：对某应用先记 `deny/always`，委派操作该应用 → 观察工具直接报错且未弹审批卡；设置页删除该记录后恢复审批。
