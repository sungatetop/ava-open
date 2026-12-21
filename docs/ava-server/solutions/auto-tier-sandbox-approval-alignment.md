---
title: Auto 档审批与沙箱影响面对齐实施方案
description: 让 Auto（自动审批）档下受 OS 沙箱约束的写类命令免审，工作区内与系统临时目录的写/删不再弹审批卡，影响面外操作 fail-closed 升级审批——对齐 dsh 的「沙箱先行、拒绝升级」模型。
keywords: 审批档位, 沙箱, 权限引擎, workspace-write, 临时目录, escalation, dsh
author: AI 助手
date: 2026-11-24
status: draft
category: solutions
---

# Auto 档审批与沙箱影响面对齐实施方案

## 1. 背景与问题

Agent 的工作区卫生纪律（临时脚本任务结束后清理）已进入系统提示词，但实际执行清理时，删除文件走 shell 工具，被审批引擎归为 **Exec（Critical）风险类**，在缺省的 Auto 档下**每次都弹审批卡**——清理一条 `_tmp_*` 也要用户点一次确认，纪律形同虚设。

更深层的问题是**审批层与沙箱层结论打架**：

- `ava-sandbox` 的 Windows restricted-token 后端已明确放行工作区内删除（`workspace_tests.rs`：「工作区内删除不应被拒（临时脚本清理是正常行为）」）；
- 但审批引擎在命令**执行前**就按工具风险等级把 Exec 全部拦截弹卡，沙箱链路根本轮不到执行；
- 弹卡批准后，命令走的执行路径（Auto 档 → Mutating 命令进沙箱）与免审后将走的路径**完全相同**——审批卡在 Auto 档没有提供任何额外约束，纯粹是中断摩擦。

## 2. dsh 设计参考

dsh（deepseek-harness）对同类问题的处理范式（本仓 `deepseek-harness/` 可查证）：

1. **沙箱先行，审批兜底**：bash/pwsh 工具统一经 `SandboxProvider.confine` 执行，`workspace-write` 模式在 OS 层只授权 workspace root + `/tmp`；被拒命令返回结构化 `sandbox: { mode, denied: true }`，支持升级权限的命令可重试一次并请求审批（fail-closed）。审批不做命令级细分。
2. **临时路径第一类化**：`workspace-changes` 插件定义 `temporaryRoots` + `isTemporaryPath`，scratch 路径「never enter the change summary」，产物展示天然干净。
3. **破坏性清理走模型自觉**：引擎不按命令强制审批，期望模型在删文件前经 `ask_user_question` 主动征询。

## 3. ava 代码现状盘点

### 3.1 已有的关键设施（本次方案的地基，全部已存在）

| 设施 | 位置 | 现状 |
| --- | --- | --- |
| 审批预检引擎 | `ava-server/src/sessions/mode/engine.rs` `SessionPermissionEngine::evaluate` | 规则预检（deny/allow）→ shell 只读白名单 → 档位分发；Auto 档拦 Exec/External 弹卡 |
| 沙箱执行契约 | `ava-toolkit/src/sandbox/contract.rs` | `SandboxExecMode`（Auto/SandboxAll/DirectAll）+ `CommandRisk` 关键词分类 + `should_sandbox`（Auto: Mutating 进沙箱，ReadOnly 直通） |
| 结构化拒绝信号 | `SandboxExecResult.sandbox_denied / denial_reason` | Windows 后端按「非零退出 + OS access denied 文案」归因，不再关键词猜测 |
| 沙箱拒绝升级 | `SandboxEscalator` trait（`contract.rs`）+ `HostSandboxEscalator`（`ava-server/src/bridges/approval.rs`） | 沙箱拒 → 查常驻授权 → 审批卡 → `AllowedOnce` 直通重放（`escalated: true`）；**已在 session 装配时注入**（`session_run/handle.rs` L209） |
| 档位→沙箱模式联动 | `TierExecModeSource`（`ava-server/src/sessions/mode/tier_exec.rs`） | Full 档 → `DirectAll`；其余档位维持基线模式（全局静态设置，缺省 `Auto`） |
| Windows 沙箱写根 | `ava-sandbox/src/platform/windows.rs` `execute_isolated` | `WorkspaceWrite` 模式仅对 **cwd（工作区根）** 授写 ACL；写根外操作 OS 层拒绝 |

### 3.2 结论

ava 已具备 dsh 式「沙箱先行 + 拒绝升级」的完整 seam；且 Auto 档在沙箱之外还有 **AI 审核（AutoReview）层**做语义把关——这是 ava 对 dsh approval 层的增强，落地时不可被沙箱免审绕过（详见 M2 回退分析）。真正对齐只需要：给沙箱的写根补上 scratch 根（M1，已落地）。

## 4. 目标行为矩阵（按最终落地状态修订）

| 操作 | 现状（Auto 档） | 最终落地 |
| --- | --- | --- |
| 工作区内写/删（`Remove-Item ./_tmp_x`） | AI 审核裁决：意图一致 → approve 静默放行；意图不明 → escalate 弹卡 | **不变**（M2 回退；M1 保障 scratch/工作区写不因沙箱失败） |
| scratch 根（`<temp>/ava-scratch`）写/删 | 沙箱拒绝 → 升级弹卡 | **免沙箱拒绝**，AI 审核照常裁决（M1） |
| 工作区外写/删（`C:\ProgramData` 等） | 弹卡，批准后**无约束执行** | 免审尝试 → 沙箱拒 → **升级审批卡**（fail-closed，比原先多一层强制约束）（M1） |
| 只读白名单命令（rg/git log） | 免审直通 | 不变 |
| 未命中写关键词的命令（`python x.py`） | AI 审核裁决 | 不变 |
| Manual 档任何非只读 | 弹卡 | 不变（用户显式要求逐次确认） |
| Full 档 | 全放行 + DirectAll 直通 | 不变 |
| Plan 档 | 只读白名单硬门禁 | 不变 |
| deny/allow 规则 | 优先级最高 | 不变（预检顺序仍在最前） |

## 5. 分阶段实施

### M1 沙箱写根扩展：专用 scratch 根（ava-sandbox）

> **2026-12-21 更新：本节「专用 scratch 根」决策已被 [ADR-005](../../decisions/adr-005-sandbox-write-root-os-temp-dir.md) 替代**——第二写根扩大为整个 OS 临时目录（工具侧边界校验与沙箱 ACL 同口径，`scratch_root()` 已删除，`grant_write_acl` 幂等化）。下文保留为历史记录。

**实施状态：已完成**。实现与原方案有一处偏差——**不授权整个 OS temp 根，改为专用 scratch 根 `<OS 临时目录>/ava-scratch`**：

- Windows 的 `SetNamedSecurityInfoW` 会把新增 ACE 同步传播到**全部既有后代**，对 temp 根授权会遍历整棵树（实测 47k+ 文件、数分钟），且污染其它应用的临时文件 DACL（曾导致 `read_only_denies_file_write` 回归——temp 下只读沙箱写不再被拒，需全树清理恢复）；
- 专用 scratch 根语义等价（scratch 有确定归宿），授权范围收敛、首次授权后增量成本为零。

**改动**：

1. `ava-sandbox/src/lib.rs` 新增跨平台约定 `scratch_root()` → `<OS temp>/ava-scratch`（文档注明 workspace-write 第二写根、提示词同源引用）；
2. `ava-sandbox/src/platform/windows.rs` `execute_isolated` 的 `WorkspaceWrite` 分支：`create_dir_all(scratch_root())` 后对 scratch 根授 logon + Everyone 写 ACL（与 cwd 授权同构）。

**已知语义边界**：scratch 根的写 ACL 随 WorkspaceWrite 执行持久存在，ReadOnly 沙箱模式下写 scratch 根**仍会通过**（受限 token 的限制检查在该 DACL 下通过）——只读沙箱对 scratch 根不再严格只读。可接受：scratch 本就是临时产物区，且现状中只读分类命令本就直通执行（无任何约束），此边界严格优于现状。已在 `scratch_root()` 文档注明。

**测试**（`ava-sandbox/src/platform/windows_tests.rs`）：

- `workspace_write_allows_os_temp_scratch_write_and_delete`：cwd 在工作区、目标在 scratch 根 → `Set-Content` / `Remove-Item` 均放行；
- `workspace_write_denies_outside_cwd_write`：越界目标从 temp 下改为**用户主目录根**（temp 已入写根，原目标失效）→ 仍拒绝。

**跨平台**：Linux（`ava-linux-sandbox` policy `writable_roots`）与 macOS（seatbelt profile）宿主侧装配时把 `scratch_root()` 加进写根即可，后端遍历逻辑已就绪；Windows 为开发主平台先行落地。

**规模**：实际 ~35 行 + 测试。

### M2 审批预检对齐（ava-server）——已实施后回退

**最终状态：回退**。原方案（Auto 档对「将进 workspace-write 沙箱的写类命令」免审）实施并跑通 mode 测试后，全量回归暴露了与既有 **AI 审核（AutoReview）机制的设计冲突**，遂回退。

**冲突分析**：

1. Auto 档对 Exec 命令的真实流程是「AI 审核优先」（[approval.rs](../../../crates/ava-server/src/bridges/approval.rs)）：`evaluate` 返回 needs_user → 常驻授权检查 → **AI Reviewer 三态裁决**（approve → 静默放行，不弹卡；deny → 阻断；escalate → 人工卡）。桥接层在 `allowed && !needs_user` 时直接短路放行。
2. 免审预检返回 `allowed: true` 会让命令**完全绕过 AI 审核**——这丢失的是**语义把关**：拦「`Remove-Item -Recurse ./` 删光工作区」「`rm -rf /`」这类命令。沙箱只做**影响面把关**（写根外必拒），对写根内的破坏无能为力；AI 审核恰恰是拦写根内破坏的那一层，两者不可互相替代。
3. 免审的实际收益被高估：Auto 档下与会话意图一致的命令本就被 AI 审核 approve 后静默放行（不弹卡），用户感知的摩擦远小于「每次 Exec 弹卡」的直觉；免审省下的只是审核调用的延迟/成本，代价是整层语义把关。

**回退内容**：`engine.rs` 4.5 步预检、`SessionModeState.baseline_exec_mode` 字段、mode_tests 4 个免审用例与既有断言改动，全部恢复原状。

**保留的结论性认识**（供后续讨论）：

- 想消除 AI 审核的延迟成本，正确方向是**把常驻授权规则（AlwaysCommand）命中检查前移到 AI 审核之前**（用户显式信任的命令直接放行），而非按命令风险静态免审；
- Manual 档的弹卡摩擦是用户显式选择，不动；
- M1（scratch 写根）与 M4（提示词）不受此回退影响，保留。

**dsh 对照**：dsh 也没有「沙箱化即免审」——它同样保留 approval 层（workspace-write ↔ approval: ask），ava 的 AI 审核正是 ava 对 dsh approval 层的增强替代，不应被沙箱绕过。

### M3 升级链路验证（无代码改动，验证为主）

`HostSandboxEscalator` 已注入（`session_run/handle.rs` L209），M1/M2 落地后端到端验证：

1. Auto 档会话让 Agent 执行 `Remove-Item C:\ProgramData\xxx`（写根外）→ 期望先免审放行 → 沙箱拒绝（`sandbox_denied: true`）→ 升级审批卡弹出，reason 展示 `denial_reason`；
2. 对升级卡点「始终允许该命令」→ 常驻授权落盘 → 后续同命令免审直通重放（`escalated: true`）；
3. 升级卡拒绝 → fail-closed，拒绝结果原样回填。

若验证发现升级链路存在断点（如审批卡未携带 denial_reason、常驻授权未命中升级键），在本阶段补修。

### M4 提示词环境段补临时根信息（ava-harness）

**实施状态：已完成**。

1. `ENVIRONMENT_TEMPLATE` 新增一行 `- Scratch directory (sandbox-writable, for one-off scripts and intermediate files): {{scratch_dir}}`；
2. `environment_vars` 注册表新增 `scratch_dir` 变量（`<OS temp>/ava-scratch`；harness 不依赖 sandbox crate，内联计算并注释锚定权威定义 `ava-sandbox::scratch_root()`）；
3. 早前落地的「工作区卫生纪律」条目同步改指 scratch 目录（"in the scratch directory listed in the Environment section"）。

**规模**：实际 ~10 行，`cargo test -p ava-harness system_prompt` 14 用例全过。

### M5（可选，独立评估后再做）

- **只读命令沙箱化**：`should_sandbox(Auto, _) = true`（ReadOnly 命令也进 ReadOnly 沙箱），把「未命中写关键词但实际有写」的命令从「直通无约束」降级为「沙箱内失败 + 升级」。安全性更好，但只读命令进受限 token 存在兼容性风险（部分 CLI 写缓存/配置会失败），需先灰度观察失败率，不与 M1/M2 捆绑。
- **前端临时路径过滤**：若未来 Agent 产物有工作区外路径展示需求，套用 dsh `isTemporaryPath` 范式做变更摘要过滤。当前 scratch 在 OS temp（工作区外），工作区文件树天然不受污染，暂无必要。

## 6. 风险与回滚

1. **M1 scratch 根写授权**：Agent 可在 `<temp>/ava-scratch` 内写大文件/占用磁盘——与 dsh 授权 `/tmp` 同口径，可接受；授权范围收敛在专用目录，不触碰 temp 树其余部分。已知边界：该 ACL 持久存在，ReadOnly 沙箱模式下 scratch 根仍可写（严格优于现状的「只读分类命令直通执行」）。
2. **M2 免审范围扩大**：仅覆盖「判定为 Mutating → 实际进 WorkspaceWrite 沙箱」的命令，执行约束与今天批准后完全一致，无新增攻击面；用户显式选 Manual 档仍逐次审批。出问题直接 revert `evaluate` 的 4.5 步即可，无数据迁移。
3. **关键词分类的固有漏洞**：`CommandRisk::of` 是子串启发式，漏判的写命令（如 `python x.py`）归为 ReadOnly 直通——**现状已如此**（今天弹卡批准后同样直通），M2 不改变该批命令的任何行为；彻底解决靠 M5 的只读沙箱化。
4. **Windows 网络面**：沙箱对网络策略在 Windows 后端尚未强制（Linux 已有 seccomp/bwrap 禁网能力）；免审命令的网络能力与今天批准后一致，不因本方案扩大。
5. **兼容性**：M2 不改变任何命令的实际执行环境（沙箱路径与批准后同一条）；M1 仅新增一个授权目录。

## 7. 验证清单

- [ ] `cargo test -p ava-sandbox`（含新增 temp 写根用例）
- [ ] `cargo test -p ava-toolkit`（沙箱契约回归）
- [ ] `cargo test -p ava-server`（审批引擎回归 + 新增免审用例）
- [ ] 冒烟（local 供应商）：Auto 档让 Agent 清理工作区 `_tmp_*` 文件 → 全程无审批卡；
- [ ] 冒烟：Auto 档让 Agent 写工作区外路径 → 沙箱拒 → 升级审批卡出现；
- [ ] 冒烟：升级卡「始终允许」后同命令免审直通重放；
- [ ] Manual 档回归：同操作仍逐次弹卡。

## 8. 实施顺序与规模

| 阶段 | crate | 规模 | 依赖 |
| --- | --- | --- | --- |
| M1 沙箱写根 + temp | ava-sandbox（后端三平台跟进） | ~30 行 | 无 |
| M2 审批预检免审 | ava-server | ~40 行 | M1（否则免审的 scratch 写会被沙箱拒后走升级，功能可用但体验打折） |
| M3 升级链路验证 | - | 验证 | M1+M2 |
| M4 提示词环境段 | ava-harness | ~10 行 | 无 |
| M5 只读沙箱化（可选） | ava-toolkit | 独立评估 | 遥测数据支撑 |

总计约 80 行核心改动，单阶段均远低于 800 行评审上限，可按 M1 → M2 → M3 → M4 独立提交评审。
