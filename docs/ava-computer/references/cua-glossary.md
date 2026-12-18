---
title: Computer Use 术语表（领域模型）
description: 统一 ava-computer 与 CUA 相关文档/代码/评审中的核心术语——输入路由、窗口级让路、直播观察窗、授权与实例策略——避免"独立窗口""后台操作"等口语词造成设计漂移。
keywords: CUA, computer-use, 术语表, 领域模型, 后台输入, 直播观察窗, 窗口级让路
author: AI 助手
date: 2026-12-17
status: done
category: references
---

# Computer Use 术语表

本表为 `ava-computer` 相关设计、ADR、代码注释与评审的统一词汇。口语里的"独立窗口""后台操作"不进入决策文档，一律使用下列术语。

## 输入路由

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **系统输入（system input）** | 经 OS 输入队列注入真实键鼠事件（Windows `SendInput` / enigo；macOS `CGEventPost`）。会移动系统光标、改变前台窗口与焦点。 | 受 `system_input_enabled` 门控（ADR-002），派发前经 input-gap 等待用户静默（ADR-006）。仅在 `computer` 未指定目标窗口时使用。 |
| **后台输入路由（background input route）** | 把输入直接定向投递到目标窗口，不触碰系统输入队列：Windows `PostMessage` 窗口消息（Win32/UIA 语义动作）；macOS AX 动作 + `CGEventPostToPid`。 | 不移动光标、不改前台窗口、不改系统焦点。`computer` 指定 `app_id`/`window_title` 时走此路由（ADR-008 D1）。 |
| **语义通道（semantic channel）** | `UiSnapshot` + `UiAction`：读取 UIA/AX 树、按 ref 执行 pattern 动作（Invoke/Value/Toggle/ExpandCollapse/SelectionItem/Scroll/SetFocus）。 | pattern 路径不抢焦点；`UiAction` 的坐标兜底与 `focus` 动作属于例外（ADR-008 背景中列为抢焦点来源）。 |
| **窗口截图坐标系** | 以 `screenshot(app_id/window_title)` 所捕获窗口的**物理像素**为单位的坐标，原点 = 窗口矩形左上角（含标题栏/边框）。 | 携带目标窗口的 `computer` 键鼠 `coordinate` 一律用此坐标系，输入层负责换算到客户区坐标（ADR-008 D2）。**不是**模型视图像素：小窗 2x 放大与请求视图投影都只改变模型看到的图，物理尺寸取 `original_width`/`original_height`。 |
| **请求视图投影（request-view projection）** | 构建模型请求时把截图按长边/字节预算缩放编码后的结果（ADR-016 D1/D3）；工具结果本身只携带 `local_path` 引用。 | 投影只影响模型请求，**不改**原始文件与物理坐标契约；老图按引用可重投影恢复。预览帧不参与投影（不落盘、非 attachment）。 |

## 用户共存

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **input-gap（输入静默窗口）** | 系统输入派发前等待用户最近输入静默 `quiet_ms`（默认 800ms），最多等 `max_wait_ms`（默认 3000ms），超时返回 `USER_ACTIVE`。空闲时长由 Raw Input 监视器提供，并排除带 `AGENT_INPUT_TAG` 的自身注入（ADR-014）。 | 只作用于系统输入路径（ADR-006 D3）。 |
| **`AGENT_INPUT_TAG`（自身输入标记）** | enigo 注入时写入 `dwExtraInfo` 的常量 `0x44534843`，Raw Input 侧据此把自身注入与真实用户输入区分开。 | 所有 enigo 注入必须经 `enigo_settings()`；禁止直接 `Settings::default()`（ADR-014 D1）。 |
| **窗口级让路（window-level yield）** | 后台输入派发前判断"用户是否正在操作目标窗口"：目标窗口是前台且 `idle_ms() < quiet_ms` → 等待/`USER_ACTIVE`；目标窗口不在前台 → 立即派发。 | 扩展 ADR-006，仅作用于后台路由（ADR-008 D5）。判定基于"前台窗口 + 系统最近输入时刻"，不引入全局钩子。 |
| **`USER_ACTIVE`** | 结构化错误：用户正在操作，本次输入未派发。 | 不是重试到底，也不静默放弃；决策权交回模型。 |
| **`BACKGROUND_INPUT_UNSUPPORTED`** | 结构化错误：目标窗口所属框架不支持后台输入（UWP/WinUI/WPF 鼠标、UWP 键盘）。 | 预检直接返回，**不**降级到系统输入（ADR-008 D4）；UWP 判定复用 ADR-011 的宿主检测，不另建第二套逻辑。 |
| **`TARGET_WINDOW_MINIMIZED`** | 结构化错误：目标窗口已被最小化，后台输入与预览均不执行。 | **不**自动还原窗口（`ShowWindow(SW_RESTORE)` 会激活窗口抢焦点，ADR-008 D12）；决策权交回模型/用户。 |
| **dispatched ≠ 生效** | 后台投递成功只代表消息已发出，不代表目标 App 已处理。 | 模型须用 `screenshot` / `UiSnapshot` 自验效果（ADR-008 D4）。 |

## 授权

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **每应用授权（consent）** | 按应用身份（规范化 exe 路径等）记录的 `allow/deny` × `session/always` 授权记录。 | 后台输入与语义通道同样适用（ADR-003 / ADR-005 / ADR-008 D6）。 |
| **`always_app`** | 审批卡选项：本次放行 + 写该应用 `allow/always` consent。 | 不落工具级会话授权（ADR-005 D1/D2）。 |
| **应用级托管（app-level trust）** | 免批判定的第一判据是"目标应用是否已授权"，而非"单个动作危不危险"：一次授权覆盖该应用内全部动作（点击/输入/滚动/选择）。 | 取代"逐动作审核"作为主路径（ADR-018 D1）；仅在 `Auto` 档生效，`Manual` 仍逐次询问。 |
| **应用身份键（`app_key`）** | 由 exe 路径归一化得到的授权主键（trim、`\`→`/`、全小写），`cua-consents.json` 以它为键。 | 与应用标识 `app_id` 不是同一概念；不得用 `app_id` 直接当键（ADR-003 D2）。 |
| **`unknown` 目标** | exe 路径解析不出时的 `app_key` 占位值（如管理员权限进程）。 | **永不落盘**授权（ADR-003 D3）；只能经会话能力授权托管（ADR-018 D6）。 |
| **授权作用域（scope）** | 应用授权的有效期：`session`（仅内存，会话结束失效）/ `always`（落 `cua-consents.json`）。 | 会话能力授权**只有** `session`，不落盘（ADR-018 D7）。 |
| **会话能力授权（capability grant）** | 不对应具体应用、对整类动作生效的会话内授权，当前两类：系统键鼠接管、无法识别目标。 | 只存 `SessionModeState` 内存；进 `permission-rules.json` 或 `cua-consents.json` 一律不允许（ADR-018 D7）。 |
| **系统键鼠接管（capability）** | 对 `SYSTEM_INPUT_ACTIONS`（`key`/`type`/各类 click/`scroll`）的会话级授权：首次问一次，授予后本会话不再问。 | 与 `system_input_enabled` 开关正交：开关是硬门禁（ADR-002），本授权只是审批层豁免；带已授权目标应用的键鼠调用走应用级托管，不单问（ADR-018 D5）。 |
| **只读动作** | 不改变桌面状态、无需审批的 `computer` 动作：`screenshot` / `wait` / `cursor_position`。 | 在 `effective_metadata` 按 `arguments.action` 降级为 low（ADR-018 D3）。 |
| **托管分类（`CuaAskTarget`）** | 审批前对一次电脑操作调用的归类：`None` / `ReadOnly` / `App` / `SystemInput` / `UnknownApp`。 | 由 `ava-computer` 的 `CuaApprovalTargets::classify` 计算，`ava-server` 只消费结果（ADR-018 D2）。 |
| **AI 审核器（reviewer）** | 用模型对一次拟审批调用给出意见的组件。 | 改造后只在**确定要弹卡**时运行，结论仅作卡片建议默认项，不再直接放行/拒绝（ADR-019 D1/D2）；超时 5s（ADR-019 D4）。 |
| **建议默认项（suggest）** | 卡片上被预选中但未生效的选项，来源是审核器意见。 | 用户点击后才成为决定；审核失败时留空，不隐式放行也不隐式拒绝（ADR-019 D3）。 |
| **卡片去重** | 同一 `tool_call_id` 的审批请求只入栈一次，终态由 `approval_resolved` 收口。 | 不是"合并审批/批量审批"——同一时刻的多张卡仍各自独立（ADR-018 D9）。 |
| **审批档位（tier）** | 会话级审批策略：`Manual` / `Auto` / `Full` / `Custom`，另有独立的计划（plan）硬门禁。 | 规则预检优先于档位；应用级托管只在 `Auto` 档生效（ADR-018 D1）。 |

## 可见性

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **直播观察窗（live preview window）** | 独立 Tauri WebviewWindow（label `cua-preview-<windowKey>`，类管家窗悬浮、置顶、可拖、不抢焦点），显示被操作窗口的低帧率（1–2 fps）JPEG 画面。 | **纯观察不可交互**：不含系统指针，点击不向目标窗口转发输入；仅预览已授权访问过的窗口；空闲 60s / 回合结束 10s 关闭（ADR-008 D7，形态由 ADR-015 修订）。 |
| **多预览与 LRU 驱逐** | 每会话最多 3 个预览窗口，每个目标窗口一个；超出时淘汰最近一次访问时间最早者。 | 被淘汰/关闭的预览停止捕获，不影响其他预览；上限与驱逐策略见 ADR-015 D2。 |
| **记忆性 dismiss** | 用户手动关闭某预览后，该窗口在本会话内不再自动打开该预览。 | 仅对当前会话与客户端运行期有效；重启客户端后重置（ADR-015 D5）。 |
| **`preview_enabled`（显示实时预览开关）** | 用户级开关，落 `computer-use-settings.json`，默认 `true`。 | 关闭即关闭全部预览且此后不再打开，**不影响模型操作**；与 `enabled` / `system_input_enabled` 相互独立（ADR-015 D9）。 |
| **`minWindowSize`（预览小窗门槛）** | 宽或高低于 80 逻辑像素的窗口不打开预览。 | 系统小配件、工具提示等不预览（ADR-015 D7）。 |

## 实例策略

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **现有实例（existing instance）** | 用户当前正在使用的那份 App 进程/窗口（同一份文档与登录态）。 | 默认操作对象（ADR-008 D8）。 |
| **专属实例（dedicated instance）** | 用户明确要求隔离时，由 Agent 启动的同桌面普通新实例（独立进程、可选独立 profile）。 | 仅做进程/数据隔离，不做桌面级隔离（ADR-008 D8）。 |
| **隔离桌面（isolated desktop）** | `CreateDesktop` 创建不可见桌面并在其中启动 App 实例，输入队列与用户桌面完全分离。 | **已否决**（ADR-008 备选 B）：macOS 无对等物、窗口不可跨桌面迁移、单实例应用冲突、GPU 应用截图可能黑屏。 |

## 参考

- [ADR-002：系统输入默认关闭](../decisions/adr-002-system-input-gating.md)
- [ADR-003：每应用授权](../decisions/adr-003-per-app-consent.md)
- [ADR-005：always_app 不落工具级会话授权](../decisions/adr-005-always-app-scope.md)
- [ADR-006：系统键鼠注入前等待用户输入静默](../decisions/adr-006-input-gap.md)
- [ADR-007：窗口级截图](../decisions/adr-007-window-level-screenshot.md)
- [ADR-008：后台输入路由与直播观察窗](../decisions/adr-008-background-input-and-live-preview.md)
- [ADR-009：快照持有 UIA 原生引用](../decisions/adr-009-snapshot-native-reference.md)
- [ADR-010：key + modifiers 分离参数](../decisions/adr-010-key-modifiers-chord.md)
- [ADR-011：UWP CoreWindow 快照穿透](../decisions/adr-011-uwp-corewindow-penetration.md)
- [ADR-012：快照 expand_menus](../decisions/adr-012-popup-window-snapshot.md)（已由 ADR-013 替代）
- [ADR-013：WinUI 菜单逐项展开](../decisions/adr-013-winui-menu-per-item-expand.md)
- [ADR-014：input-gap 改用 Raw Input + AgentInputTag 排除自身注入](../decisions/adr-014-input-gap-agent-input-tag.md)
- [ADR-015：cua-preview 对齐 dsh app-cast 行为语义](../decisions/adr-015-cua-preview-app-cast-alignment.md)
- [ADR-016：截图改引用式 + 请求视图确定性投影](../decisions/adr-016-screenshot-attachment-projection.md)（含 12-17 坐标注记勘误）
- [ADR-018：电脑操作审批改为应用级托管 + 会话能力授权](../decisions/adr-018-app-level-trust-for-computer-ops.md)
- [ADR-019：AI 审核器退为弹卡建议器](../decisions/adr-019-reviewer-advisory-on-card.md)
