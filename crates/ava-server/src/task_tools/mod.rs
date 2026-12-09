//! 定时任务公共工具面（A2-1 泛化）：增查改删四件，SOLO 对话与 butler 等所有
//! 会话共用（`handle_assembly::build_run_handle` 全会话注入）。
//!
//! 任务落既有 `tasks` 调度器（user.db `tasks` 表）。agent 自建任务（不限
//! butler——butler 只是 agent 的一种形态，SOLO 对话、群聊、团队成员等智能体
//! 会话同样经本工具面创建）统一沿用 `TaskSource::Butler` 存储标签（历史
//! 字面量，DB 兼容；工具面展示 `agent`）。到期时调度器经 `butler_trigger`
//! 投递提醒信件到 butler 常驻会话（信件型触发，
//! 不派生 task 会话；butler 会话由 `ButlerHost::ensure` 启动期保证存在）。任务
//! 对用户可见、可暂停/删除（自动化页「我的」列表同列表展示）——「自主承诺」
//! 护栏的落点；[`MAX_AGENT_TASKS`] 硬顶防提醒任务失控膨胀。
//!
//! 工具清单：
//! - `schedule_task`：创建定时提醒/跟进任务；
//! - `list_tasks`：列出全部任务（含用户 UI 创建的 `owner` 任务）；
//! - `update_task`：改标题/内容/触发时机，或暂停/恢复（enabled）；
//! - `delete_task`：删除任务。

mod delete_task;
mod list_tasks;
mod schedule_task;
mod update_task;

pub(crate) use delete_task::DeleteTaskTool;
pub(crate) use list_tasks::ListTasksTool;
pub(crate) use schedule_task::ScheduleTaskTool;
pub(crate) use update_task::UpdateTaskTool;

use ava_harness::tool::AgentTool;
use std::sync::Arc;

/// agent 自建任务硬顶（护栏）：按 `TaskSource::Butler` 来源计数（agent 自建
/// 任务统一沿用该来源标签），超限拒绝创建，防提醒任务失控膨胀。
pub(crate) const MAX_AGENT_TASKS: usize = 10;

/// 装配定时任务公共工具集（全会话注入，`handle_assembly` 调用）。
pub(crate) fn build_all(tasks: Arc<crate::tasks::TaskManager>) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(ScheduleTaskTool::new(Arc::clone(&tasks))),
        Arc::new(ListTasksTool::new(Arc::clone(&tasks))),
        Arc::new(UpdateTaskTool::new(Arc::clone(&tasks))),
        Arc::new(DeleteTaskTool::new(tasks)),
    ]
}

/// 构造文本型工具结果：content 单 Text 块（模型面），details 透传结构化数据。
pub(super) fn text_result(
    text: String,
    details: serde_json::Value,
) -> ava_harness::tool::AgentToolResult {
    ava_harness::tool::AgentToolResult {
        content: vec![ava_providers::ContentBlock::Text { text }],
        details,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 提取字符串参数（缺失/类型不符 → None）。
pub(super) fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(serde_json::Value::as_str)
}

/// RFC3339 → 本地 "MM-dd HH:mm" 展示（解析失败回退原串）。
pub(super) fn fmt_time(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| rfc3339.to_string())
}

/// 任务来源展示标签：agent 自建统一展示 `agent`（不限 butler——butler 只是
/// agent 的一种形态）；存储层沿用历史 `butler` 字面量，仅展示层语义泛化。
pub(super) fn source_label(source: crate::tasks::TaskSource) -> &'static str {
    match source {
        crate::tasks::TaskSource::Owner => "owner",
        crate::tasks::TaskSource::Butler => "agent",
    }
}

#[cfg(test)]
#[path = "task_tools_tests.rs"]
mod tests;
