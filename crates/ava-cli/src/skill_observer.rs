//! skill-learning 会话观察适配器（CLI 主线程 Agent）。
//!
//! 与 `ava-server` 的适配器同构：端口桥接 + 调度核心委托
//! [`ava_skill_learning::SkillLearningRuntime`]。差异仅在开关来源——CLI 无
//! app-settings 基础设施，走环境变量 opt-in（对齐设计文档「config.toml + env」），
//! 在注入点一次性判定（env 进程内恒定）：
//! - `AVA_SKILL_LEARNING_ENABLE=1`（或 `true`）：启用；
//! - `AVA_SKILL_LEARNING_DISABLE`（任意值）：强制关闭（逃生舱优先级最高）；
//! - 未设置：默认关闭。
//!
//! 分析路径为 heuristic（LLM 后端注册属 server 装配，CLI 不引入 provider 路由复杂度）。

use std::path::Path;
use std::sync::{Arc, Weak};

use serde_json::Value;

use ava_harness::tools::ports::{SessionObserver, ToolOutcomeKind};
use ava_skill_learning::types::{ObservationEvent, ObservationOutcome};
use ava_skill_learning::{RecordFields, SkillLearningRuntime};

/// CLI 运行开关（env opt-in + 逃生舱 + 防反馈循环守卫）。
fn enabled_for(workspace: &Path) -> bool {
    if std::env::var_os("AVA_SKILL_LEARNING_DISABLE").is_some() {
        return false;
    }
    let enable = std::env::var("AVA_SKILL_LEARNING_ENABLE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !enable {
        return false;
    }
    !ava_skill_learning::is_inside_skill_learning_storage(workspace)
}

/// 按工作区构造主线程 Agent 的会话观察者（未启用返回 `None`，引擎零开销）。
pub fn observer_for(workspace: &Path) -> Option<Arc<dyn SessionObserver>> {
    if !enabled_for(workspace) {
        return None;
    }
    let env_project_dir = std::env::var("AVA_PROJECT_DIR").ok();
    let ctx = ava_skill_learning::resolve_project_context(workspace, env_project_dir.as_deref(), None);
    let runtime = SkillLearningRuntime::new(
        ctx.project_id,
        ctx.project_name,
        workspace.to_string_lossy().to_string(),
        None,
        false,
    );
    // 启动维护（fire-and-forget）：decay + 观察清理 + pending 清理三件套。
    let (obs_opts, inst_opts) = (runtime.obs_opts.clone(), runtime.inst_opts.clone());
    let observer = Arc::new_cyclic(|weak: &Weak<CliSkillObserver>| CliSkillObserver {
        runtime,
        self_ref: weak.clone(),
    });
    tokio::spawn(async move {
        ava_skill_learning::run_startup_maintenance(&obs_opts, &inst_opts);
    });
    Some(observer as Arc<dyn SessionObserver>)
}

/// CLI 会话观察适配器。
struct CliSkillObserver {
    runtime: SkillLearningRuntime,
    /// 自引用（`on_turn_end` 升级为 Arc 后 spawn 调度任务）。
    self_ref: Weak<Self>,
}

impl SessionObserver for CliSkillObserver {
    fn on_user_message(&self, session_id: &str, turn: u64, text: &str) {
        self.runtime.record(
            ObservationEvent::UserMessage,
            session_id,
            turn,
            RecordFields { message_text: Some(text.to_string()), ..Default::default() },
        );
    }

    fn on_assistant_message(&self, session_id: &str, turn: u64, text: &str) {
        self.runtime.record(
            ObservationEvent::AssistantMessage,
            session_id,
            turn,
            RecordFields { message_text: Some(text.to_string()), ..Default::default() },
        );
    }

    fn on_tool_start(&self, session_id: &str, turn: u64, tool: &str, input: &Value) {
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
        let Some(this) = self.self_ref.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            this.runtime.schedule();
        });
    }
}
