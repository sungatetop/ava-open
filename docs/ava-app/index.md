---
title: ava-app 文档索引
description: ava-app（Tauri 桌面客户端：薄壳 + ava-server 边车）文档套件入口：目录结构、阅读顺序与维护约定。
keywords: ava-app, Tauri, 薄壳, sidecar, 文档索引, React
author: AI 助手
date: 2026-10-15
status: done
category: index
---

# ava-app 文档索引

`ava-app` 是 ava 平台的桌面客户端（Tauri 2 薄壳 + React 19 Webview）：壳只负责宿主窗口与 `ava-server` 边车进程生命周期，**全部业务逻辑在边车**，前端经 HTTP(REST) + WebSocket 消费。前端 280 文件 / 约 5.6 万行（React + TypeScript + Tailwind 4 + zustand + framer-motion），Rust 壳 8 文件约 1600 行。

## 目录结构

```
docs/ava-app/
├── index.md                        # 本文件（套件入口）
├── design/                         # 设计：架构/总体/模块设计
│   ├── architecture-overview.md    # 架构总览（实现态）
│   ├── ava-app-design.md           # 薄壳 + sidecar 奠基设计（迁移）
│   ├── desktop-arch-design.md      # 桌面架构 v1（openworker 边车初稿，留档，迁移）
│   ├── desktop-arch-claude-code.md # 桌面架构 v3（claude-code 引擎 + openworker 部署，迁移）
│   ├── ava-app-plugin-design.md    # 插件模块设计（迁移）
│   ├── ava-app-skill-management-design.md      # 技能管理设计（迁移）
│   ├── ava-app-floating-orb-chat-design.md     # 悬浮球对话设计（迁移）
│   ├── ava-app-design-tokens.html  # design-tokens 静态可视化（迁移）
│   ├── automation-modal-layout.html # 自动化任务弹窗布局三方案对比原型
│   ├── quick-command-prototype.html # 快捷指令（自定义提示词模板）交互原型
│   ├── app-contract.md             # AppHost App 契约（冻结版：setup(ctx)/能力面收窄/manifest/ctx.agent/总线事件/能力贡献 contributes）
│   ├── app-host-design-system.md   # AppHost 设计系统（tokens/语义组件/输入区契约/验证记录）
│   └── app-host-preset-apps.md     # AppHost 预置 App 设计（slot 注入面/管理域收敛/实证截图）
├── decisions/                      # 决策：ADR（架构决策记录）
│   ├── adr-001-thin-shell-server-sidecar.md
│   ├── adr-002-sidecar-lifecycle-and-resource-seeding.md
│   ├── adr-003-api-domain-split-single-fetch-client.md
│   ├── adr-004-types-domain-split-engine-contract-mirror.md
│   ├── adr-005-zustand-domain-stores-event-applier.md
│   ├── adr-006-updater-contract-coupling.md
│   ├── adr-007-app-host-directory-esm-over-package-format.md
│   ├── adr-008-app-host-manifest-inject-and-config.md
│   ├── adr-009-app-host-contributes-contract-accuracy.md
│   ├── adr-010-plugin-as-app-contributes-flatten.md        # 插件以 App contributes 形态扁平化
│   ├── adr-011-plugin-composable-contributes-on-server-base.md  # 插件可组合 contributes 基座收敛服务端
│   ├── adr-012-no-mentor-mechanism-cross-instance-as-nurture.md  # 不引入导师机制（跨实例即养成）
│   ├── adr-013-team-creation-message-flow-and-contract.md  # 团队创建消息流与契约（成员可选模型等）
│   ├── adr-014-team-manual-creation-entry-retained.md      # 保留手动建团入口
│   ├── adr-015-css-single-source-motion-tokens.md          # CSS 单源 + 动效 tokens
│   ├── adr-016-prompt-cache-hit-rate-display.md            # Prompt 缓存命中率展示
│   ├── adr-017-team-card-workspace-path-and-member-id-unique.md  # 团队卡 workspace_path 只读绑定 + 成员 id 唯一
│   └── adr-018-manual-team-creation-workdir-mode-choice.md  # 手动建团补充 workdir_mode 两态选择（缺省 teams_subdir）
├── plans/                          # 计划：宏观 roadmap/背板类
│   └── roadmap.md                  # 后续计划
├── solutions/                      # 解决方案：具体功能/问题的实现方案
│   ├── ava-app-message-rendering-plan.md       # 消息渲染方案（迁移）
│   ├── ava-app-turngroup-impl-plan.md          # TurnGroup 实现方案（迁移）
│   ├── ava-app-tool-result-structured-render-plan.md  # 工具结果结构化渲染（迁移）
│   ├── canvas-markdown-rendering-alignment-plan.md    # Canvas Markdown 渲染对齐（迁移）
│   ├── ava-app-modules-plan.md     # 功能模块分阶段实施计划（迁移）
│   ├── ava-app-packaging-plan.md   # 安装包制作计划（迁移）
│   ├── ava-app-agent-team-generate-agents-logic.md  # 团队「生成智能体」功能逻辑梳理
│   ├── model-centric-model-engine-plan.md      # 模型引擎「以模型为中心」改造方案
│   ├── model-centric-model-engine-impl-plan.md  # 模型引擎「以模型为中心」实施计划
│   ├── model-engine-interaction-optimization-plan.md  # 模型引擎交互优化方案（参考 dsh web 供应商发现流程）
│   ├── app-manifest-evolution-plan.md           # App Host manifest 包形态演进方案
│   └── ava-app-quick-command-plan.md            # 快捷指令（自定义提示词模板）实现方案
├── reports/                        # 报告：评审/进度/发布说明
│   ├── development-progress-20261015.md   # 开发进度
│   ├── ava-app-design-taste-review.md     # 设计品味评审
│   ├── ava-app-message-rendering-review.md  # 消息渲染评审（迁移）
│   ├── ava-app-butler-team-takeover-verification-20261219.md  # 管家接管团队优化（Batch 0-3）+ ADR-018 交互验证报告
│   └── release-notes-0.7.3.md              # 发布说明 v0.7.3
└── references/                     # 参考资料：指南/外部框架分析/评审
    ├── reference-index.md          # 参考资料（源码地图 / 关联文档）
    ├── README.md                   # 使用指南入口
    ├── agent-square-guide.md       # 智能体广场指南
    ├── agent-team-guide.md         # 智能体团队指南
    ├── canvas-guide.md             # 画布指南
    ├── chat-guide.md               # 对话指南
    ├── group-chat-guide.md         # 群聊指南
    ├── orchestration-guide.md      # 编排指南
    ├── plugins-guide.md            # 插件指南
    ├── settings-guide.md           # 设置指南
    ├── tasks-guide.md              # 任务指南
    ├── screenshots/                # 指南配图
    ├── ava-app-ui-review.md        # UI 评审（迁移）
    ├── ava-app-style-review.md     # 样式评审（迁移）
    ├── ava-app-ui-style-review.md  # UI 样式评审（迁移）
    ├── ava-app-uiux-productization-review.md  # UI/UX 产品化评审（迁移）
    └── ava-app-team-mode-ux-review.md         # 团队模式 UX 评审（迁移）
```

## 阅读顺序建议

1. [架构总览](design/architecture-overview.md) — 先建立全貌：进程模型、壳职责、前端分层。
2. ADR 按编号顺序读 — 每篇聚焦一个「为什么这样设计」的决策。
3. 历史设计（[ava-app-design](design/ava-app-design.md) → [desktop-arch v1](design/desktop-arch-design.md) → [v3](design/desktop-arch-claude-code.md)）— 理解架构演进来龙去脉。
4. [参考资料](references/reference-index.md) — 按需查阅源码地图与关联文档。

## 维护约定

- 代码行为变更时，同步更新 `design/architecture-overview.md` 与受影响的 ADR。
- 新增重要决策时，新增 ADR（编号递增，不重写旧 ADR）。
- 阶段性里程碑（功能落地、重构完成）追加 `reports/development-progress-<YYYYMMDD>.md`。
- 源码为本套文档的权威依据；文档与代码冲突时以代码为准并修正文档。
