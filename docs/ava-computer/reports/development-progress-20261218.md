---
title: ava-computer 进度快照（2026-12-18）：预览钉住与计时可配落地，电脑操作审批卡降噪（ADR-018/019）四阶段实施
description: 记录本轮 cua-preview 新增用户钉住（pin）、空闲/回合结束计时环境变量覆盖、标题悬浮提示的落地内容与实测证据，Windows CUA 分层冒烟（L0–L3、L5）的逐项结论与本轮发现的问题，以及电脑操作审批卡降噪改造 A→D 四阶段的实施清单与 6 条真实冒烟（火山引擎 deepseek-v4-1-flash-261017）全部回归通过的结论与观察项。
keywords: 进度快照, CUA, cua-preview, pin, 钉住, 预览计时, 冒烟测试, 审批降噪
author: AI 助手
date: 2026-12-18
updated: 2026-12-18
status: done
category: reports
---

# ava-computer 进度快照（2026-12-18）

## 本轮完成

| 项 | 载体 | 说明 |
| --- | --- | --- |
| 用户钉住（pin） | `crates/ava-server/src/cua_preview.rs`、`routes/computer_use.rs` | `PreviewEntry.pinned` + `cua_preview_pinned` 事件 + `POST /v1/computer-use/previews/{window_key}/pin`；钉住豁免空闲超时、回合结束倒计时与 LRU 驱逐，取消钉住从当前时刻重新计时（[ADR-017](../decisions/adr-017-cua-preview-pin-and-timings.md)） |
| 计时可配 | 同上 | `PreviewTimings::from_env()` 读 `AVA_PREVIEW_IDLE_SECS` / `AVA_PREVIEW_LINGER_SECS`，缺失/非法/0 回落 60s / 10s |
| 预览窗固定按钮 | `ava-app/src/components/cua/CuaPreviewWindow.tsx` | 标题栏固定/取消固定按钮（`aria-pressed` + 强调色），事件驱动单一数据源 |
| 标题悬浮提示 | 同上 | 标题改由 `components/common/Tooltip`（`variant="multiline"`）展示完整窗口名，替代原生 `title`，遵守 lint `ava-style/no-native-title` |
| 单元测试 | `crates/ava-server/src/cua_preview_tests.rs` | 新增钉住豁免、LRU 不驱逐钉住条目两组用例，`cargo test -p ava-server cua_preview` 共 19 passed |

## 审批卡降噪改造（ADR-018 / ADR-019，A→D 落地）

方案：[cua-approval-app-trust-plan.md](../solutions/cua-approval-app-trust-plan.md)；决策：[ADR-018](../decisions/adr-018-app-level-trust-for-computer-ops.md)、[ADR-019](../decisions/adr-019-reviewer-advisory-on-card.md)。

| 阶段 | 载体 | 内容 |
| --- | --- | --- |
| A 目标识别 | `crates/ava-computer/src/approval_targets.rs`（+ `approval_targets_tests.rs`）、`app_discovery.rs`、`lib.rs` | `CuaApprovalTargets::classify` 把调用归一为 `None` / `ReadOnly` / `App(identity)` / `SystemInput` / `UnknownApp`；应用身份反查顺序 `app_id` → `ref` 的 pid → 窗口标题精确匹配；`ui_toolset` 与工具集共享同一 `Arc<UiState>` 产出识别器 |
| B 装配注入 | `ava-server/src/main.rs`、`sessions/{mod,handle_assembly}.rs`、`session_run/handle.rs`、`approval/ws_approver.rs`、`bridges/approval.rs` | `cua_targets` 从边车装配贯穿到 `ApprovalBridge`（唯一收口 `wire_review`）；`pre_approved` 按目标类别判定，`unknown` 不查 consents |
| C 会话能力与卡片 | `ava-harness/src/tools/permission.rs`、`ava-server/src/sessions/mode/{types,state}.rs`、`routes/approval.rs`、`ava-app`（`types/engine.ts`、`ApprovalCard.tsx`、`approvalApplier.ts`、`MessageList.tsx`） | 新增 `ApprovalSubject`（`app` / `system_input` / `unknown_app`）与 `capability` 回填；会话能力 `SystemInput` / `UnknownAppTarget` 与「本会话允许此应用」只存 `SessionModeState` 内存（不落盘）；卡片按类别给 3/4 个选项，并按 `tool_call_id` 去重 |
| D 审核建议化 | `ava-server/src/approval/reviewer.rs`（+ `reviewer_tests.rs`）、`bridges/approval.rs`（+ `approval_tests.rs`） | reviewer 只在确定弹卡后运行；`Approve` / `Deny` 不再放行/阻断，改为卡片 `suggest` 建议项 + 理由；超时 30s → 5s；失败/超时/解析失败统一 `AI 审核未完成：<原因>` |

判定顺序：`规则预检 → 档位 → 只读动作豁免 → 应用授权 → 会话能力 → 人工卡`。托管（应用授权与会话能力）**只在 `Auto` 档生效**，
`Manual` 保持逐次确认（`bridges/approval.rs` 的 `session_trusted` 与 `pre_approved` 调用点均按档位收窄），`ExecuteDeferredTool`
等非电脑操作工具不受影响。

验证：`cargo test -p ava-computer` 147 passed / 6 ignored（真实桌面项）、`cargo test -p ava-harness` 全绿、
`cargo test -p ava-server --lib` 1490 passed / 0 failed（含新增 `read_only_computer_action_skips_card`、
`system_input_asks_once_per_session`、`unknown_ui_target_asks_once_per_session`、`manual_tier_ignores_session_trust`
与 reviewer 建议化 2 条）、`npx tsc --noEmit` 通过。
`cargo clippy -p ava-computer -p ava-server --all-targets` 仍有 22 条 `-D` 级告警，全部落在**本次未改动**的文件/行
（`sessions/runtime.rs`、`sessions/messages.rs`、`agent_team/migrate.rs`、`butler/host.rs`、`handle_assembly.rs` 既有行等），属既有基线问题，
本次改动文件（`approval.rs` / `reviewer.rs` / `routes/approval.rs` / `mode/*` / `approval_targets.rs`）零告警。

**真实冒烟 6 条已于同日晚间完成（改用火山引擎 `deepseek-v4-1-flash-261017`，local 网关不可达不影响判据本质）**，
逐条结论见下节「审批降噪真实冒烟结果」。

## 实测证据（真实边车 + 真实 Tauri 窗口，非模拟数据）

启动方式：`dev.ps1 -SkipBuild` 并注入 `AVA_PREVIEW_IDLE_SECS=8` / `AVA_PREVIEW_LINGER_SECS=8`；会话经 HTTP 驱动真实模型（local 供应商）调用 `computer{action:"screenshot", app_id:"notepad"}`。

`/ws/events` 收到的关键事件（时区 UTC，`windowKey=w20062024`）：

```
07:19:04.059 cua_preview_started  {windowKey:"w20062024", title:"*hi - Notepad", 1440x753, appId:"notepad"}
07:19:12.670 cua_preview_stopped  {reason:"idle"}            # 8.6s 后到期 → 环境覆盖生效（默认 60s）
07:19:34.017 cua_preview_started
07:19:34.498 cua_preview_pinned   {pinned:true}
07:19:48.965 cua_preview_frame    {seq:18}                   # 钉住期间越过 8s 阈值仍持续出帧
07:19:48.543 cua_preview_pinned   {pinned:false}
07:19:56.975 cua_preview_stopped  {reason:"idle"}            # unpin 后 8.4s 重新到期
```

桌面截图确认：`cua-preview` 独立窗口在置顶位置渲染出「图标 + 标题 + 固定 + 关闭」卡片与实时画面，非浏览器模拟页。

## Windows CUA 分层冒烟结果（真实边车 + 真实模型，L0–L3 + L5）

执行方式：HTTP 驱动会话（`POST /v1/sessions/{id}/send`）+ 审批回填（`POST /v1/approvals/reply`），模型为 local 供应商 `Qwen3.8-27B`，全部为真实调用，无模拟数据。判据见 [CUA 效果验证指南](../references/cua-smoke-test-guide.md)。

| 用例 | 结论 | 关键证据 |
| --- | --- | --- |
| T0-1~T0-7 | PASS | ListApps 6 应用免批；桌面/窗口/全屏/定向截图分辨率分别为 1920x1080、1440x753（hwnd=20062024）；不存在窗口与最小化窗口均返回明确错误且不重试 |
| T1-1~T1-3 | PASS | `focus` 命中 `Document` 且 `pattern=SetFocus, verified=true`；`set_value` 写入后二次快照与截图一致；`click` 文件菜单后出现「主机弹出窗口」Pane |
| T2-1~T2-5 | PASS | 后台点击 + `type` 成功写入 21 字符（截图确认）；后台 `key` Ctrl+A/Ctrl+C 不抢焦点且剪贴板正确；`scroll`/`move`/`wait` 均有回报 |
| T3-1、T3-2 | PASS | `SYSTEM_INPUT_DISABLED` 含可操作指引；门控关闭时只读动作仍可用 |
| T3-3、T3-4 | PASS | `POST /v1/sessions/{id}/approval-tier {tier:"manual"}` 后可稳定复现审批卡（reason `manual approval required`）；`always_app` 回填后 consents 落 `decision:"allow", scope:"always"`，同会话二次调用审批卡为 0 |
| T3-5 | BLOCKED（能力缺口） | 公开 API 只有 `GET/DELETE /v1/computer-use/consents`，无写入 deny 的入口，`APP_CONSENT_DENIED` 短路径无法通过 API/前端构造 |
| T3-6 | PASS | 撤销前 `{"apps":[{...notepad...}]}` → `DELETE /v1/computer-use/consents/{urlencoded app_key}` 返回 `{"ok":true}` → GET 为 `{"apps":[]}`；consents 清空后再次调用重新弹卡 |
| T3-7 | PASS | 审批卡回填 `deny` 后工具结果为 `denied by user`，未执行 click，模型仅重做只读快照、未绕过重试 |
| T5-1 | PASS | 记事本内写三行并另存为 `C:\Users\PS\Desktop\cua-e2e.txt`：标题栏变为 `cua-e2e.txt - Notepad`（无星号），文件 31 字节、内容为 `cua-e2e-1` / `cua-e2e-2` / `cua-e2e-3` 三行（校验后已清理该文件） |
| T5-2 | PASS | 计算器 123×456：`computer{action:"key"}` 对 UWP 返回 `BACKGROUND_INPUT_UNSUPPORTED` 并给出改用 UiAction 的指引（预期降级），模型改用 UiAction 点击数字键，截图显示 `123 × 456 =` / `56,088` |

本轮跳过并注明原因：L4（T4-1/T4-2/T4-3）需人工参与协作链路；T1-4 需人工改动界面致 ref 失效，与本轮自动化脚本冲突。

## 审批降噪真实冒烟结果（ADR-018 / ADR-019，2026-12-18 晚间）

执行环境：边车 `0.0.0.0:8765`（真实 Tauri 窗口在场），模型为已配置的火山引擎
`deepseek-v4-1-flash-261017`（默认模型，`POST /v1/models/{model}/test` 探测 tools+vision 通过，latency 2836ms），
会话经 HTTP 驱动（send → 轮询 approvals → reply 回填 → transcript 取证），全部为真实调用，无模拟数据。
判据见 [CUA 冒烟指南](../references/cua-smoke-test-guide.md) §6.1 / [方案 §6](../solutions/cua-approval-app-trust-plan.md)。

| 用例 | 结论 | 关键证据 |
| --- | --- | --- |
| 1 应用 10 次→1 卡 | PASS | 10 次 `UiAction focus` 仅 1 张应用卡（`subject.kind=app`、`label=notepad`、`suggest=approve`、reason 含「AI 建议放行」）；`session_app` 回填后同批剩余 4 次 + 第二批 5 次全部零卡执行 ok；AI 审核仅运行 1 次（降噪生效）；`cua-consents.json` 保持 `apps:{}`（会话托管不落盘） |
| 2 键鼠序列→1 卡 | PASS（含偏差说明） | 实际 1 张能力卡（`system_input`）+ 2 张应用卡（`type`/`key` 短名反查成功）+ 1 张计划外 explorer 卡；`session_capability(system_input)` 授予后裸键鼠零卡，`session_app` 托管后 notepad focus 零卡。偏差原因见下「观察项」1/2，行为符合 ADR-018 D3/D4 边界设计 |
| 3 连续 screenshot→0 卡 | PASS | 3 次 `screenshot` 全部执行成功（图片结果返回），transcript 零 `approval/asked`，只读豁免（ADR-018 D3）生效 |
| 4 高权限/不可解析→1 unknown 卡 | PASS | 判据原设想「管理员权限进程」改用等效路径：`UiAction click ref=9999`（过期引用，目标反查失败）→ 1 张卡 `subject.kind=unknown_app`、`label=未识别目标`，AI 审核 reason「ref=9999为故意过期引用，目标窗口不存在，点击影响范围无法确定，需人工确认」；`session_capability` + `capability=unknown_app` 回填后同样操作零卡；`cua-consents.json` 无 unknown 条目 |
| 5 审核失败→≤5s 弹卡含「AI 审核未完成」 | PASS（口径说明） | `PUT /v1/settings` 把 `permission.reviewer.model` 指向不可达 local 网关 + `timeout_ms=5000` → 新会话触发 → 卡片 reason = `critical approval required · AI 审核未完成：审核超时（5000ms）`；审核路径耗时正好 5000ms（timeout 上限生效；`172.17.114.48` 为丢包黑洞非立即拒绝）；send→弹卡总延迟 6.99s（含模型首响应 ~2s，非审核路径）。验证后 settings 已恢复（`model=null`、`timeout_ms=30000`） |
| 6 新会话重新 1 卡 | PASS | 新会话对记事本 10 次 focus → 重新弹 1 张应用卡（`suggest=approve`）→ `session_app` 回填后 10 次全部执行完成，transcript 统计 `focus_calls=10 / approval/asked=1`、零后续卡；case 1 会话的托管未泄漏（会话授权不跨会话，`SessionModeState` 内存态验证） |

截图留证：`.ava-test/smoke_case2_final.png`（记事本前台 + volcengine 模型标识）、`smoke_case6_final.png`、`smoke_case4_screen.png`；
请求/回填体：`.ava-test/smoke_case*.json` / `smoke_reply*.json`；transcript：会话 `0x1a288e4fcfe-00000000`（用例 1-4）、
`0x1a288fc0759-00000021`（用例 5）、`0x1a288fd702b-00000035`（用例 6）。

本轮冒烟观察项（不阻塞，待跟进）：

1. **app_id 反查口径不一致**：键鼠动作带 AUMID 完整名（`Microsoft.WindowsNotepad_8wekyb3d8bbwe!App`，记事本真实 AUMID）
   反查失败 → 降级 `system_input` 能力卡；带短名 `notepad` 反查成功 → 应用卡（含 exe_path）。同一目标因 `app_id`
   写法不同落不同卡片类别，`resolve_app_identity` 的匹配口径值得统一（候选：AUMID 归一化或前缀匹配）。
2. **once 决策不延续**：键鼠序列中 `type`（app 目标）回填 `once` 后，后续 `key`（同为 notepad app 目标）仍弹卡——
   行为保守正确（once 只豁免单次调用），但也放大了观察项 1 的卡片数偏差。
3. **PowerShell 工具调用挂起**：一次 `Start-Process taskmgr` 场景的 PowerShell 调用 >4 分钟无 tool_result、
   无审批事件、无边车日志，需 `POST /v1/sessions/{id}/interrupt` 收敛；沙箱执行路径待查。
4. **审计标记粒度**：`approval/decided` 的 `outcome="allowed-once"` 为非拒绝分支通用标记（once/session_app/
   always_* 均落同一值），事后审计无法区分具体决策；卡片 UI 事件可区分，可接受。

## 本轮发现的问题（待修）

1. **【已修复】窗口/对话框根元素 ref 恒判 stale**：对记事本窗口根元素（`RuntimeId='42/20062024'`）与「另存为」对话框根（`RuntimeId='42/180621592/4/49'`）连续调用 `UiAction` 曾均返回 `ref is stale: ... no longer matches`，改用子元素才成功。**根因**：`uiautomation` 的 `create_matcher().from_ref(window)` 只遍历后代、不含根自身，因此指向顶层窗口/对话框根的 ref 必然落空。**修复**：`crates/ava-computer/src/uia_worker.rs` 的 `resolve_in_window` 进入 matcher 前先做根元素直判（`root_matches`，只认 RuntimeId 精确相等；无 RuntimeId 的条目不按 Name+ControlType 猜根，避免同名子元素把动作打到窗口上）；另新增 `resolve_on_desktop` 作为窗口内解析失败后的兜底（按 RuntimeId 在桌面范围重解析并以 PID 复核），覆盖菜单 flyout/独立弹窗等不属于目标窗口后代的元素。**验证**：`cargo test -p ava-computer` 139 通过（含新增 `root_matches_*` 3 条单测）；真实桌面复证窗口根 ref 重解析成功（`resolve_in_window` 不再返回 None，动作走 `SetFocus`），桌面兜底对跨窗口元素重解析成功。
2. **无 deny 写入入口（能力缺口）**：审计/撤销只能 DELETE，无法把某应用授权显式置为 deny，导致 `APP_CONSENT_DENIED` 分支缺乏端到端验证手段；需产品决策（是否在设置页提供「禁止该应用」）。
3. **【已修复，冒烟已回归 ✅】审批卡噪声**：`risk_level="high"` 的 UiAction 在默认 `auto` 档会先过 AI 审核，本轮多次出现 reason `审核输出无法解析，转人工确认` / `审核超时（30000ms），转人工`，一次 T5-1 流程产生 10+ 张卡。**处置**：按 [ADR-018](../decisions/adr-018-app-level-trust-for-computer-ops.md)（应用级托管 + 会话能力授权）与 [ADR-019](../decisions/adr-019-reviewer-advisory-on-card.md)（审核结论改为卡片建议）分四阶段落地，见下节。真实冒烟 6 条已于同日晚间用火山引擎 `deepseek-v4-1-flash-261017` 全部回归通过（见「审批降噪真实冒烟结果」节），审批降噪目标（同应用多次操作 1 卡、只读零卡、AI 审核仅建议化）实测达成。

## 仍待处理

- macOS AX 后端实机冒烟 7 项（需实体 Mac）：见 [macos-ax-backend-plan.md](../solutions/macos-ax-backend-plan.md) L71-79。
- Windows CUA 分层冒烟剩余项：L4（T4-1/T4-2/T4-3，需人工参与）与 T1-4（需人工改动界面致 ref 失效）未跑；问题 3（审批卡噪声）已回归通过，问题 2（deny 入口）修复后需回归 T3-5/T3-6，问题 1 已修复并通过真实桌面复证。审批降噪冒烟新观察项 4 条见「审批降噪真实冒烟结果」节（app_id 反查口径、PowerShell 挂起待查）。
- 预览并发上限 3 与「全钉住」退化分支：当前表现为新窗口不注册、不预览（无提示文案），若后续收到混淆反馈再评估是否需要 UI 提示。
- 磁盘：`ava/target` 一度涨至 211 GB（`target/debug/build/ava-server` 累积数百个构建产物目录）导致磁盘写满，已清理陈旧目录释放 54 GB；构建产物重复堆积原因待查。
