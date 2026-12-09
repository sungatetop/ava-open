//! skill-learning 运行时适配器 — 实现 [`ava_harness::tools::ports::SessionObserver`] 端口。
//!
//! 调度链路：
//! - 引擎埋点（用户/助手消息、工具开始/结果）→ 脱敏落盘（调度核心在
//!   [`ava_skill_learning::SkillLearningRuntime`]，本层只做开关门控与端口桥接）；
//! - turn 结束 spawn 异步调度：分析 → instinct upsert → 聚类生成 SKILL.md 草稿
//!   → 生命周期决策（Skip 保护用户手写）→ 落盘；
//! - 全程错误隔离：任何失败仅 `tracing::warn!`，绝不影响引擎主循环。
//!
//! 项目身份走 `ava_skill_learning::resolve_project_context` 身份链（env → git remote
//! → git root → 工作区哈希；git-remote 身份经 projects.json 注册表跨 clone 共享）。
//! 注入范围：主会话引擎（create / restore）；子代理与团队成员引擎默认不注入。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use serde_json::Value;

use ava_harness::tools::ports::{SessionObserver, ToolOutcomeKind};
use ava_harness::transcript::UserPartition;
use ava_skill_learning::types::{ObservationEvent, ObservationOutcome};
use ava_skill_learning::{RecordFields, SkillLearningRuntime};

/// 运行时装配设置（server 启动时解析，会话创建时消费）。
#[derive(Clone)]
pub struct SkillLearningSettings {
    /// app-settings 句柄：`skillLearning.enabled` 回调内实时读取（设置页切换即刻生效）。
    settings: crate::app_settings::AppSettings,
    /// LLM 分析后端是否已装配（`backend = "llm"` 且启动时注册成功）。
    llm_enabled: bool,
    /// 存储根目录覆盖（测试注入；`None` = 按分区 `skill_learning()` 派生）。
    root_dir: Option<PathBuf>,
}

impl SkillLearningSettings {
    pub fn new(settings: crate::app_settings::AppSettings) -> Self {
        Self {
            settings,
            llm_enabled: false,
            root_dir: None,
        }
    }

    /// 标记 LLM 分析后端已装配（main.rs 启动注册成功后调用）。
    pub fn with_llm_backend(mut self) -> Self {
        self.llm_enabled = true;
        self
    }

    /// 存储根目录覆盖（测试）。
    pub fn with_root_dir(mut self, root: std::path::PathBuf) -> Self {
        self.root_dir = Some(root);
        self
    }

    /// 分区内运行时开关（实时读取该分区 app-settings + 逃生舱环境变量）。
    fn enabled_in(&self, partition: &UserPartition) -> bool {
        if std::env::var_os("AVA_SKILL_LEARNING_DISABLE").is_some() {
            return false;
        }
        self.settings
            .skill_learning_in(partition)
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::enabled_in`]。
    fn enabled(&self) -> bool {
        self.enabled_in(&self.settings.partition())
    }

    /// 按分区 + 工作区构造会话观察者；开关关闭或工作区位于该分区的学习存储目录内
    /// （防反馈循环）时返回 `None`（引擎侧零开销）。
    pub fn for_workspace_in(
        &self,
        partition: &UserPartition,
        workspace: &Path,
    ) -> Option<Arc<SkillLearningObserver>> {
        if !self.enabled_in(partition) {
            return None;
        }
        let root = self
            .root_dir
            .clone()
            .unwrap_or_else(|| partition.skill_learning());
        if workspace.starts_with(&root) {
            return None;
        }
        let observer = SkillLearningObserver::new(workspace, self.clone(), root);
        // 启动维护（fire-and-forget）：decay + 观察清理 + pending 清理三件套。
        let (obs_opts, inst_opts) = (
            observer.runtime.obs_opts.clone(),
            observer.runtime.inst_opts.clone(),
        );
        tokio::spawn(async move {
            ava_skill_learning::run_startup_maintenance(&obs_opts, &inst_opts);
        });
        Some(observer)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::for_workspace_in`]。
    pub fn for_workspace(&self, workspace: &Path) -> Option<Arc<SkillLearningObserver>> {
        self.for_workspace_in(&self.settings.partition(), workspace)
    }
}

/// 会话观察适配器（按工作区隔离；经 [`SkillLearningSettings::for_workspace_in`] 构造）。
pub struct SkillLearningObserver {
    settings: SkillLearningSettings,
    /// 调度核心（观察落盘 + turn 级调度 + 进化生成，见 runtime.rs）。
    runtime: SkillLearningRuntime,
    /// 自引用（`on_turn_end` 升级为 Arc 后 spawn 调度任务）。
    self_ref: Weak<Self>,
}

impl SkillLearningObserver {
    /// 按工作区构造（项目身份走 `resolve_project_context` 身份链：
    /// env → git remote → git root → 工作区哈希，git-remote 身份跨 clone 共享）。
    fn new(workspace: &Path, settings: SkillLearningSettings, root: PathBuf) -> Arc<Self> {
        let env_project_dir = std::env::var("AVA_PROJECT_DIR").ok();
        let ctx = ava_skill_learning::resolve_project_context(
            workspace,
            env_project_dir.as_deref(),
            Some(&root),
        );
        let runtime = SkillLearningRuntime::new(
            ctx.project_id,
            ctx.project_name,
            workspace.to_string_lossy().to_string(),
            Some(root),
            settings.llm_enabled,
        );
        Arc::new_cyclic(|weak| Self {
            settings,
            runtime,
            self_ref: weak.clone(),
        })
    }

    /// turn 结束调度（调用方已在 spawned task 中）。
    fn schedule(&self) {
        self.runtime.schedule();
    }
}

impl SessionObserver for SkillLearningObserver {
    fn on_user_message(&self, session_id: &str, turn: u64, text: &str) {
        if !self.settings.enabled() {
            return;
        }
        self.runtime.record(
            ObservationEvent::UserMessage,
            session_id,
            turn,
            RecordFields {
                message_text: Some(text.to_string()),
                ..Default::default()
            },
        );
    }

    fn on_assistant_message(&self, session_id: &str, turn: u64, text: &str) {
        if !self.settings.enabled() {
            return;
        }
        self.runtime.record(
            ObservationEvent::AssistantMessage,
            session_id,
            turn,
            RecordFields {
                message_text: Some(text.to_string()),
                ..Default::default()
            },
        );
    }

    fn on_tool_start(&self, session_id: &str, turn: u64, tool: &str, input: &Value) {
        if !self.settings.enabled() {
            return;
        }
        self.runtime.record(
            ObservationEvent::ToolStart,
            session_id,
            turn,
            RecordFields {
                tool_name: Some(tool.to_string()),
                tool_input: Some(input.to_string()),
                ..Default::default()
            },
        );
    }

    fn on_tool_result(
        &self,
        session_id: &str,
        turn: u64,
        tool: &str,
        output: &str,
        outcome: ToolOutcomeKind,
    ) {
        if !self.settings.enabled() {
            return;
        }
        self.runtime.record(
            ObservationEvent::ToolComplete,
            session_id,
            turn,
            RecordFields {
                tool_name: Some(tool.to_string()),
                tool_output: Some(output.to_string()),
                outcome: Some(match outcome {
                    ToolOutcomeKind::Success => ObservationOutcome::Success,
                    ToolOutcomeKind::Failure => ObservationOutcome::Failure,
                    ToolOutcomeKind::Interrupted => ObservationOutcome::Interrupted,
                }),
                ..Default::default()
            },
        );
    }

    /// 回合结束：spawn 异步调度（同步立即返回，不阻塞主循环收尾）。
    fn on_turn_end(&self, _session_id: &str, _turn: u64) {
        if !self.settings.enabled() {
            return;
        }
        let Some(this) = self.self_ref.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            this.schedule();
        });
    }
}

#[cfg(test)]
#[path = "skill_learning_tests.rs"]
mod tests;
