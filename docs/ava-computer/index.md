---
title: ava-computer 文档索引
description: ava-computer crate 文档夹入口：Windows/macOS 桌面控制（语义快照、键鼠注入、窗口预览）的决策、方案、报告与参考资料导航，附阅读顺序与维护约定。
keywords: ava-computer, 文档索引, 目录, 导航, CUA, Computer Use
author: AI 助手
date: 2026-12-18
status: done
category: index
---

# ava-computer 文档索引

`ava-computer` 是 ava 的桌面控制层（CUA）：UIA 语义快照与操作、系统键鼠注入（前台/后台双路由）、窗口级截图与实时预览捕获。
crate 概况速览见源码 crate 文档 [lib.rs](../../../crates/ava-computer/src/lib.rs)。

## 目录结构

```
docs/ava-computer/
├── index.md                                              # 本文件（入口）
├── design/                                               # （暂空）架构/总体设计
├── decisions/                                            # 决策记录（ADR，19 篇）
│   ├── adr-001-listapps-app-discovery.md                 # 应用发现 ListApps；UiSnapshot/UiAction 以 app_id 定位
│   ├── adr-002-system-input-gating.md                    # 系统输入默认关闭，主会话 computer 跟随 enabled 注册
│   ├── adr-003-per-app-consent.md                        # 每应用授权以规范化 exe 路径为键，always/session 两档
│   ├── adr-004-uiaction-app-id-parameter.md              # UiAction 增加可选 app_id（授权与免批的身份锚）
│   ├── adr-005-always-app-scope.md                       # always_app 只放行本次 + 写应用 consent
│   ├── adr-006-input-gap.md                              # 注入前等用户输入静默，超时 USER_ACTIVE
│   ├── adr-007-window-level-screenshot.md                # 按窗口截图；全屏截图固定取主屏
│   ├── adr-008-background-input-and-live-preview.md      # ★ 后台输入路由（不抢焦点）+ 直播预览窗
│   ├── adr-009-snapshot-native-reference.md              # 快照持原生引用 + 严格失效，不降级坐标
│   ├── adr-010-key-modifiers-chord.md                    # key + modifiers 分离，显式按下/逆序释放
│   ├── adr-011-uwp-corewindow-penetration.md             # UWP 先试 CoreWindow 穿透，失败即声明边界
│   ├── adr-012-popup-window-snapshot.md                  # 快照纳入同进程 popup/flyout 并标注来源窗口
│   ├── adr-013-winui-menu-per-item-expand.md             # WinUI 菜单逐项展开（推翻 ADR-012 的时序判断）
│   ├── adr-014-input-gap-agent-input-tag.md              # input-gap 改 Raw Input + AgentInputTag（替代 ADR-006 D1）
│   ├── adr-015-cua-preview-app-cast-alignment.md         # ★ 预览窗对齐 dsh app-cast（多预览/记忆性 dismiss/开关）
│   ├── adr-016-screenshot-attachment-projection.md       # 截图落盘引用 + 请求视图确定性投影
│   ├── adr-017-cua-preview-pin-and-timings.md            # ★ 预览钉住（pin）与计时环境变量可配
│   ├── adr-018-app-level-trust-for-computer-ops.md       # ★ 审批改「应用级托管 + 会话能力授权」，逐动作仅作例外
│   └── adr-019-reviewer-advisory-on-card.md              # ★ AI 审核器退为弹卡建议器，失败不再逐动作转人工
├── plans/                                                # （暂空）宏观路线图/backlog
├── solutions/                                            # 解决方案（具体功能/问题实现方案）
│   ├── cua-approval-app-trust-plan.md                    # ★ 审批降噪实现方案（ADR-018/019 落地）
│   ├── cua-screenshot-smoke-test.md                      # 截图管线冒烟任务指令（ADR-016 验证）
│   ├── cua-smoke-issues-optimization-plan.md             # 冒烟问题优化方案（2026-12-17 六轮实测）
│   └── macos-ax-backend-plan.md                          # macOS AX 后端实施计划（ADR-008 待办）
├── reports/                                              # 报告（进度/评审/盘点/研究）
│   ├── cua-dsh-alignment-gap-report.md                   # ava CUA 与 dsh CUA 对齐差距报告（2026-12-17）
│   └── development-progress-20261218.md                  # ★ 进度快照（预览钉住 + 计时可配 + 标题提示）
└── references/                                           # 参考资料（术语/指南）
    ├── cua-glossary.md                                   # Computer Use 术语表（领域模型）
    └── cua-smoke-test-guide.md                           # ★ CUA 效果验证指南（分层测试指令集 + HTTP 冒烟脚本）
```

## 阅读顺序建议

1. **新人建立心智模型**：[术语表](references/cua-glossary.md) → [ADR-001](decisions/adr-001-listapps-app-discovery.md)（app_id 定位）→ [ADR-002](decisions/adr-002-system-input-gating.md) / [ADR-003](decisions/adr-003-per-app-consent.md)（门控与授权）→ [对齐差距报告](reports/cua-dsh-alignment-gap-report.md)。
2. **要验证能力是否可用**：直接按 [CUA 效果验证指南](references/cua-smoke-test-guide.md) 分层跑（L0 只读 → L1 语义 → L2 像素 → L3 门控 → L4 静默 → L5 端到端）；截图相关回归另看 [截图管线冒烟](solutions/cua-screenshot-smoke-test.md)。
3. **改输入注入/截图/快照**：先读对应 ADR（注入 [ADR-006](decisions/adr-006-input-gap.md)/[ADR-008](decisions/adr-008-background-input-and-live-preview.md)/[ADR-014](decisions/adr-014-input-gap-agent-input-tag.md)；截图 [ADR-007](decisions/adr-007-window-level-screenshot.md)/[ADR-016](decisions/adr-016-screenshot-attachment-projection.md)；快照 [ADR-009](decisions/adr-009-snapshot-native-reference.md)/[ADR-012](decisions/adr-012-popup-window-snapshot.md)/[ADR-013](decisions/adr-013-winui-menu-per-item-expand.md)）。
4. **改预览窗（cua-preview）**：[ADR-015](decisions/adr-015-cua-preview-app-cast-alignment.md)（事件契约与生命周期）→ [ADR-017](decisions/adr-017-cua-preview-pin-and-timings.md)（钉住与计时）→ 源码 [`cua_preview.rs`](../../../crates/ava-server/src/cua_preview.rs) 与 [`CuaPreviewWindow.tsx`](../../ava-app/src/components/cua/CuaPreviewWindow.tsx)。
5. **改审批/授权体验**：[ADR-018](decisions/adr-018-app-level-trust-for-computer-ops.md)（应用级托管与例外）→ [ADR-019](decisions/adr-019-reviewer-advisory-on-card.md)（审核器降级）→ [实现方案](solutions/cua-approval-app-trust-plan.md) → [术语表「授权」节](references/cua-glossary.md)。

## 维护约定

- 新决策进 `decisions/`（ADR 编号在 `ava-computer` 内递增，一篇一决策，结论变化写新 ADR 并互标 `supersedes`）；
- 具体功能/问题的实现方案（`*-plan.md` / `*-impl.md`）进 `solutions/`，宏观路线图才进 `plans/`；
- 冒烟实测结论、进度快照、对齐盘点进 `reports/`（按日期命名）；分层测试指令集与术语表进 `references/`；
- `design/` 目前为空：出现跨模块架构总览（如 Windows/macOS 双后端分层）时再补 `architecture-overview.md`；
- 新增/移动文档后同步本节目录树与阅读顺序，保持入口可用。
