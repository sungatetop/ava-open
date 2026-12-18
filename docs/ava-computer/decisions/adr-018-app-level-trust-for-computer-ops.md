---
title: ADR-018：电脑操作审批改为「应用级托管 + 会话能力授权」，逐动作审核仅作例外
description: 把 UiAction / computer 的审批粒度从「每个动作一次」上移到「每个应用一次」，并用会话级能力授权覆盖系统键鼠接管与无法识别目标两类例外；同时让后端自行从 ref 反查应用身份，不再依赖模型传 app_id。
keywords: ADR, 审批, 应用级托管, CUA, 应用授权, 会话能力授权, UiAction, computer, app_key
author: AI 助手
date: 2026-12-18
status: review
category: decisions
supersedes: adr-003-per-app-consent.md（仅 D5/D6/D7 的「旁路」定位）
---

# ADR-018：电脑操作审批改为「应用级托管 + 会话能力授权」

## 状态

提议（proposed），待评审确认后转 `accepted`。**实现进度：A→D 四阶段代码已落地**（目标识别 / 装配注入 / 会话能力与卡片选项 /
审核建议化），单测全绿；真实冒烟待本机到网关 `172.17.114.48` 的连通性恢复后回归，冒烟通过即转 `accepted`。
生效范围：电脑操作类工具（`UiAction`、`computer`）的审批判定；落地载体为
`crates/ava-computer`（目标识别）、`crates/ava-server/src/bridges/approval.rs`（判定插入点）、
`crates/ava-server/src/approval/ws_approver.rs`（`pre_approved`）、`crates/ava-server/src/routes/approval.rs`（回填路由）、
`ava-app/src/components/common/ApprovalCard.tsx`（卡片选项）。

## 背景

1. **每次点击都要过一次审批。** `computer` 与 `UiAction` 的元数据统一声明 `risk_level: "high"` + `requires_approval: true`
   （`crates/ava-computer/src/computer_tool.rs:557-563`、`ui_action_tool.rs:101-108`）。`RiskClass::from_level("high")` 映射为
   `External`（`crates/ava-harness/src/tools/tool.rs:21-28`），在 `Auto` 档下被判为需人工
   （`crates/ava-server/src/sessions/mode/engine.rs:43-56`）。
2. **审核器失效一律转人工，卡片数与动作数成正比。** 解析失败、调用失败、超时三路都返回
   `ReviewDecision::Escalate`（`crates/ava-server/src/approval/reviewer.rs:473-495`），随后由
   `ApprovalBridge::handle` 走 `audit_asked` + `emit` + `approver.approve`
   （`crates/ava-server/src/bridges/approval.rs:306-323`）。默认超时 `30_000ms`（`reviewer.rs:141-152`），
   一次连续桌面任务会累积十余张卡并逐张阻塞执行。
3. **应用级免批已经存在，但命中条件苛刻。** `pre_approved` 只在 `arguments["app_id"]` 为字符串时才查
   `resolve_app_identity`（`crates/ava-server/src/approval/ws_approver.rs:146-168`）；而 `UiAction` 的 `app_id`
   是**可选**参数，模型通常只给 `ref`（`crates/ava-computer/src/ui_action_tool.rs:75-85`）。`computer` 的键鼠动作同理，
   只带 `window_title` 时永不享受免批（`ws_approver.rs:66-69`）。
4. **ref 里的应用身份在服务端不可达。** `RefEntry` 带 `pid` / `hwnd` / `window_title`
   （`crates/ava-computer/src/ui_state.rs:18-38`），`app_key_of_pid`（`app_discovery.rs:343-347`）可把 pid 归一成
   `app_key`，但 `UiState` 与 ref 登记表是 `pub(crate)`
   （`ui_state.rs:44-92`，实例在 `lib.rs:165-190` 创建），`ava-server` 拿不到，因此审批钩子无法在 `app_id` 缺失时补全身份。
5. **对照参考（deepseek harness）：** 默认放行、审批是例外（`packages/core/tools/src/pipeline.ts:305-320`）；电脑操作的授权单位是
   **应用**（`cua/src/application-access.ts:214-280`，持久化键含 AUMID/executablePath，见
   `cua/src/permission-store.ts:117-128`）；真实键鼠接管每会话只问一次（`cua/src/system-input.ts:26-52`）；
   无动作级风险分级、无批量审批、无 per-tool 永久授权。

结论：Ava 的问题不是「提示太多」，而是**授权粒度放在了错误的层级**——把电脑操作当原子高危工具逐次审核，
而这类操作的天然授权单位是应用与能力。

## 决策

### D1 应用级托管是免批主路径

电脑操作类调用的免批第一判据改为「**目标应用是否已授权**」：命中 `Allow` 时直接放行，
不弹卡、不进入 AI 审核。判定顺序固定为
`规则预检 → 档位（tier）→ 只读动作豁免(D3) → 应用授权(D1/D2) → 会话能力(D5/D6) → 人工卡`。

应用级托管**只在 `Auto` 档生效**：`Manual` 仍对每个非只读动作逐次询问（用户显式选择了逐次确认），
`Full` 本就全放行（托管无额外作用），`Custom` 按规则集判定，规则未命中时回退 `Manual` 语义。
即托管是「`Auto` 档下把高危改为按应用确认」的收窄方案，不是跨档位的全局放宽。

### D2 应用身份由后端反查，`app_id` 降为快路径

`ava-computer` 对外暴露一个只读解析入口（`CuaApprovalTargets`），内部复用 `UiState` 的 ref 登记表与 `app_key_of_pid`，
`ava-server` 在审批钩子里调用它：

- `arguments.app_id` 存在 → `resolve_app_identity`（快路径，保持现状语义）；
- 否则 `arguments.ref` → `RefEntry.pid` → `app_key_of_pid(pid)`；
- 再否则尝试 `window_title` 精确匹配可见窗口。

`app_id` 不再是免批的必要条件，工具契约（`ui_action_tool.rs:82-85`）保持可选、不新增必填参数。

### D3 只读动作豁免

`computer` 的 `screenshot` / `wait` / `cursor_position`（`computer_tool.rs:32-36`）在
`ApprovalBridge::effective_metadata` 中按 `arguments.action` 二次修正为 `risk_level: "low"` + `requires_approval: false`，
与 `ExecuteDeferredTool` 的内层工具转发（`bridges/approval.rs:200-211`）同一机制。`UiSnapshot` / `ListApps` 现状已是 low，不再变动。

### D4 未授权应用：首次弹一张应用级卡

首次对某应用发起 `UiAction` / 定向 `computer` 输入时弹**一张**卡片，四个选项：
`允许本次` / `本会话允许此应用` / `总是允许此应用` / `拒绝`。选择后两个选项后，该应用在对应作用域内的
**所有动作**（点击、输入、滚动、选择……）都不再询问。

### D5 系统键鼠接管：每会话一次

`computer` 的 9 个真实输入动作（`SYSTEM_INPUT_ACTIONS`，`computer_tool.rs:37-47`）在**没有已授权目标应用**时，
按会话能力 `SystemInput` 询问一次；授予后本会话所有键鼠注入不再询问。若调用显式携带可解析的目标应用且该应用已授权，
直接走 D1，不再单独询问键鼠接管。`system_input_enabled` 开关（ADR-002）仍作为**前置硬门禁**，未被本决策放宽。

### D6 无法识别身份的目标：会话托管

`UiAction` 解析不出应用身份（`app_key = unknown`，如管理员权限进程）时，按会话能力 `UnknownAppTarget` 询问一次；
授予后本会话内同类调用免批。`unknown` 依旧**禁止**写入 `cua-consents.json`（沿用 ADR-003 D3），即该托管不落盘。

### D7 作用域与失效边界

- 会话能力（D5/D6）只存 `SessionModeState` 内存，会话结束即失效，不落盘、不进 `permission-rules.json`；
- 应用授权沿用既有 `ConsentScope::{Session, Always}`（`crates/ava-server/src/cua_consent.rs:24-31`）：
  `本会话允许` 写内存、`总是允许` 写 `users/<uid>/cua-consents.json`；
- 「总是允许该工具」（`always_tool`）维持 ADR-005 的结论：**不**用于电脑操作类工具，避免一次授权等于对所有应用放行。

### D8 子代理继承父会话授权

子代理复用父会话的 `SessionModeState` 与 `WsApprover`（现状见 `crates/ava-server/src/subagent/host.rs:782-844`），
已授予的应用与能力对子代理同样生效；本决策不引入子代理独立的授权空间。

### D9 本轮明确不做

不做敏感应用强制名单、不做动作级风险分级、不做批量/合并审批面板、不做「应用授权撤销」的新 UI（沿用设置页既有列表）。
理由见「备选方案与否决理由」。

## 备选方案与否决理由

1. **动作级风险分级**（把 `UiAction` 拆低/中/高危，仅高危弹卡）：否决。危险度无法由控件类型穷举——
   「点击一个普通按钮」可能提交订单或删除文件；让模型自报危险度则不可作为安全判据。且卡片数仍与动作数同阶。
2. **只做前端合并与去重**：否决。阻断发生在**等待**而不是展示（`approver.approve` 是阻塞 future，
   `bridges/approval.rs:312-323`），把 10 张卡叠成 1 张长卡仍会让模型连等，用户的「允许」也无法一次覆盖后续动作。
3. **`app_id` 改为必填**：否决。会多一轮模型往返，且模型手上只有快照里的 `ref`，拿不到 exe 路径；
   后端已有 `pid → app_key` 能力（`app_discovery.rs:343-347`），反查成本更低。
4. **敏感应用强制名单**（终端/系统设置/UAC/密码管理器逐动作确认）：本轮否决。名单需长期维护且易误伤正常办公应用；
   等出现真实误操作事故再以新 ADR 追加，届时只需在 D1 之前插入一条判定。
5. **直接照搬 DSH 的「默认放行」**：否决。DSH 的默认放行建立在沙箱 + 工具白名单之上，Ava 的等价边界尚未建立；
   本决策选择「默认放行**已授权应用**」，把放行范围绑定到用户显式表达的信任，而非隐式默认。

## 后果

- **正面**：一次应用授权覆盖整段点击/输入序列，卡片数从「动作数」降到「应用数 + 2 类能力」；
  连续桌面任务不再被逐动作卡住；`app_id` 缺失导致的免批失效被消除；子代理不再重复弹卡。
- **负面**：授权爆炸半径等于该应用内全部动作，误点风险上升（缓解：作用域可选「仅本会话」，`Always` 可在设置页撤销）；
  `unknown` 会话托管期间等价于对高权限进程放行（缓解：不落盘、会话结束失效、审计留痕）；
  `ava-computer` 需新增一个跨 crate 的只读 API（`CuaApprovalTargets`），`ava-server` 装配处需持有该句柄。
- **待办**：`SessionEvent::PermissionRequired` 需扩展卡片元信息（应用名/exe 路径/托管类别），前端 TS 类型同步镜像；
  审计事件 `approval/asked` payload 增 `cua_kind` 与 `app_key`，便于事后回溯。
- **触发重审的条件**：出现「已授权应用内误操作造成不可逆损失」事故；或用户反馈需要更细粒度（按动作/按窗口）授权；
  或引入沙箱后需重新对齐 DSH 的默认放行模型。

## 验证方式

1. **单测（兄弟 `*_tests.rs`）**：
   - `CuaApprovalTargets` 分类：只读动作 → 不参与托管；`ref` 可解析 → `App{app_key}`；`ref` 无 pid → `UnknownApp`；
     `computer` 键鼠带已授权窗口 → `App`，无目标 → `SystemInput`；
   - `ApprovalBridge`：已授权应用不 `emit`；`SystemInput` 能力命中不 `emit`；未命中 `emit` 且事件带 `cua_kind`；
   - `routes/approval.rs`：`session_app` 只写内存作用域、`always_app` 在仅有 `ref` 时也能落盘、`unknown` 仍被拒绝写入。
2. **真实冒烟（边车 8765，`AVA_HOME=c:\workspace\SuperAI4\.ava-test`，local 供应商）**：
   - 对记事本连续 10 次 `UiAction`：应只出现 1 张应用卡；选「本会话允许此应用」后剩余调用零卡片；
   - `computer` 键鼠序列：首张卡选「本会话允许键鼠接管」后零卡片；
   - `computer` 连续 `screenshot`：零卡片（D3）；
   - 管理员权限进程上的 `UiAction`：1 张 unknown 卡，选托管后本会话零卡片，且 `cua-consents.json` 无新增 `unknown` 条目；
   - 新开会话：上述授权全部失效，重新各弹 1 张卡（验证 D7）。
