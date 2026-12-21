---
title: ADR-005：沙箱第二写根采用整个 OS 临时目录（替代专用 scratch 根）
description: 工具侧 Workspace 边界校验与 OS 沙箱 workspace-write 写根同口径，均授权整个 std::env::temp_dir() 及其任意子目录，替代旧的专用 scratch 根 <temp>/ava-scratch。
keywords: ADR, 沙箱, workspace-write, 临时目录, 写根, ACL, 边界校验
author: AI 助手
date: 2026-12-21
status: accepted
category: decisions
---

# ADR-005：沙箱第二写根采用整个 OS 临时目录（替代专用 scratch 根）

## 状态

已采纳（accepted）。落地载体：[workspace.rs](../../crates/ava-toolkit/src/workspace.rs)（工具侧授权根集合）、[windows.rs](../../crates/ava-sandbox/src/platform/windows.rs)（`WorkspaceWrite` 分支 + `grant_write_acl` 幂等化）、[lib.rs](../../crates/ava-sandbox/src/lib.rs)（`SandboxMode` 口径文档、删除 `scratch_root()`）、[system_prompt.rs](../../crates/ava-harness/src/tools/system_prompt.rs)（环境段 `scratch_dir` 变量值）。替代 [auto-tier-sandbox-approval-alignment.md](../ava-server/solutions/auto-tier-sandbox-approval-alignment.md) M1 记录的「专用 scratch 根」决策。

## 背景

1. 用户实测反馈（2026-12）：`WriteFile` 写 `%TEMP%\ava-scratch\smoke.mjs` 报 `path escapes the workspace` 后放开 scratch 根，但模型把一次性脚本写进 temp 的**其它**子目录（如 node 子进程默认落 `os.tmpdir()`）仍被工具侧边界校验拒绝——「临时目录中读写不应当被拒绝，这是临时工作目录」。
2. 旧决策（M1，见上述方案文档）出于性能顾虑选择了专用 scratch 根而非整个 temp 根，依据是「`SetNamedSecurityInfoW` 会把 ACE 传播到全部既有后代，实测 47k+ 文件、数分钟」。本轮重新实测：**可继承 ACE 自动传播到既有后代无需手动遍历，2000 文件树传播 ~297ms**，temp 全树（~126k 条目）一次性传播约 15–20s，且 temp 根 DACL 中已存在 Codex 沙箱留下的同类 grant ACE（CodexSandboxUsers + 多个 logon SID，已传播到后代）——「污染其它应用临时文件」在生态内是通行做法，非 ava 独有风险。
3. 旧方案遗留两处口径裂缝：工具侧 `Workspace::resolve` 只授权 primary + scratch 根，与沙箱写根不一致；专用根要求提示词「纪律」约束模型必须写 scratch 根，但模型（及第三方工具子进程）并不总是遵守。

## 决策

### D1 工具侧授权根 = 工作区主根 + 整个 OS 临时目录

`Workspace::new` 默认授权根集合加入 `canonicalize_or(std::env::temp_dir())`（先 `create_dir_all` 再规范化，规避 8.3 短名/verbatim 前缀不一致）。temp 下**任意层级的任意子目录**（含尚不存在的）写路径解析一律 `Within`。

### D2 沙箱侧 workspace-write 第二写根 = 整个 OS 临时目录

Windows 后端 `WorkspaceWrite` 分支对 `std::env::temp_dir()` 根授 logon SID + Everyone 的可继承写 ACL（与 cwd 授权同构），替代对 `<temp>/ava-scratch` 的授权。

### D3 grant_write_acl 幂等化

新增 `dacl_grants_write` 预检（`GetNamedSecurityInfoW` 枚举 DACL 中的 ACCESS_ALLOWED ACE，比对 mask/继承位/SID），全部已授予则跳过写回——避免每次 WorkspaceWrite 执行都对 temp 全树重写 DACL（首次后增量为零）。

### D4 提示词变量名保留 `scratch_dir`，值改为 temp 根

环境段行文改为「System temp directory (sandbox-writable, ...)」；**不改变量名**——自定义 agent 模板可引用 `{{scratch_dir}}`，改名会在装配期报错。

### D5 ReadOnly 模式下 temp 内写不被拒，是已知接受边界

temp 根写 ACL 随首次 WorkspaceWrite 持久存在，只读模式不回收——ReadOnly 沙箱对 temp 不再严格只读。接受理由：temp 本就是临时产物区；只读分类命令现状本就直通执行无约束；回收 ACL 同样触发全树重写，成本更高。

### D6 删除 `ava-sandbox::scratch_root()` 公共 API

专用根约定不再存在，无调用方；跨平台写根口径统一为「cwd + OS temp」（Linux/macOS 后端落地时以 `std::env::temp_dir()` 对齐）。

## 备选方案与否决理由

1. **专用 scratch 根（旧决策）**——否决：与模型实际行为不符，模型与第三方子进程可写 temp 任意子目录，任一非 scratch 落点都被工具侧拒绝或触发审批升级，反复失败；两套口径（工具侧/沙箱侧/提示词）漂移难维护。
2. **temp 下白名单子目录集合**（如 ava-scratch、ava-toolkit 专用目录）——否决：无法预知模型/子进程会写哪个子目录，白名单会不断膨胀直至等价全量授权，徒增维护成本与误判面。
3. **执行后回收 temp ACL 以维持 ReadOnly 严格性**——否决：回收与授权同样触发全树 DACL 重写，且会破坏并行会话正在依赖的授权；收益（只读沙箱对 temp 严格只读）远小于成本。

## 后果

- 正面：`WriteFile` / Exec 类命令写 temp 任意子目录不再被拒（不再弹审批卡、不再误判逃逸）；工具侧与沙箱侧/提示词三方口径一致；首次授权后增量成本为零；与 Codex 等同类沙箱做法对齐。
- 负面：① ReadOnly 沙箱对 temp 不再严格只读（D5）；② temp 全树 DACL 被追加 ACE，影响面扩大（生态内通行做法，且 only-add 不移除既有项）；③ 首次 WorkspaceWrite 执行有一次性 ~15–20s 全树传播延迟（2000 文件 ~297ms 外推）。
- 触发条件：若出现「多用户共享机器上 temp ACL 越权」或「只读沙箱必须严格隔离 temp」的产品要求，应重新审视本决策（届时优先评估 per-session 专用 temp 子根方案）。

## 验证方式

- `cargo test -p ava-toolkit workspace`：`os_temp_root_and_any_subdir_is_granted_by_default`（temp 既有子目录 + 尚不存在多层新目录均 `Within`）、`sibling_directory_with_matching_prefix_escapes`（宿主移至 temp 之外，组件边界仍拒绝）。
- `cargo test -p ava-sandbox`：`workspace_write_allows_arbitrary_temp_subdir_write_and_delete`（既有子树写/删 + 新建子树创建/写入，验证 ACE 传播与继承）、`read_only_denies_file_write_outside_temp`（ReadOnly 对 temp 外目标仍拒绝）、`workspace_write_denies_outside_cwd_write`（USERPROFILE 目标仍拒绝）。
- 幂等性由 `dacl_grants_write` 预检保证：第二次 WorkspaceWrite 执行不再写回 DACL（观察 `SetNamedSecurityInfoW` 不被重复调用即可复核）。
- 2026-12-21 实测：`cargo test -p ava-toolkit`（183 通过）、`cargo test -p ava-sandbox`（13 通过）、`cargo test -p ava-harness system_prompt`（16 通过）、`cargo clippy -p ava-toolkit -p ava-sandbox -p ava-harness --all-targets`（0 error）。
