//! task_tools 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖公共任务四件（schedule/list/update/delete）的参数校验、来源标签展示
//! 与落库副作用；任务管理器落临时目录，不触碰真实数据目录。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolProgressFn};
use ava_providers::{ContentBlock, ToolCall};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{DeleteTaskTool, ListTasksTool, ScheduleTaskTool, UpdateTaskTool, MAX_AGENT_TASKS};
use crate::tasks::{SessionMode, TaskInput, TaskManager, TaskSource};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: format!("tc_{name}"),
        name: name.to_string(),
        arguments: args,
    }
}

fn update() -> ToolProgressFn {
    Arc::new(|_| {})
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_task_tools_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn text_of(out: &AgentToolResult) -> String {
    match &out.content[0] {
        ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    }
}

/// 构造落临时目录的任务管理器（返回目录供测试结束清理）。
fn manager(tag: &str) -> (std::path::PathBuf, Arc<TaskManager>) {
    let dir = temp_dir(tag);
    let mgr = Arc::new(TaskManager::new(&dir));
    (dir, mgr)
}

/// 基线任务输入（*/30m 间隔触发，agent 自建来源）。
fn input(description: &str) -> TaskInput {
    TaskInput {
        description: description.to_string(),
        cron: "*/30m".to_string(),
        prompt: "check".to_string(),
        workspace_path: None,
        session_mode: SessionMode::Independent,
        source: TaskSource::Butler,
    }
}

// —— schedule_task ——

#[tokio::test]
async fn schedule_task_creates_agent_source_task() {
    let (_dir, tasks) = manager("sched_create");
    let tool = ScheduleTaskTool::new(Arc::clone(&tasks));

    let out = tool
        .execute(
            &call(
                "schedule_task",
                json!({"description": "查看 worker 结果", "prompt": "检查 worker A 输出", "when": "*/30m"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let id = out.details["id"].as_str().unwrap().to_string();
    let task = tasks.get(&id).unwrap();
    assert_eq!(task.description, "查看 worker 结果");
    assert_eq!(task.cron, "*/30m");
    assert!(
        matches!(task.source, TaskSource::Butler),
        "agent 自建沿用历史 'butler' 存储标签（展示层泛化为 agent）"
    );
    assert!(task.enabled, "新建任务默认启用");
    assert!(task.next_run.is_some());
    let text = text_of(&out);
    assert!(text.contains("created"), "结果文本应说明创建成功: {text}");
    assert!(
        text.contains("list_tasks"),
        "结果文本应指引管理工具: {text}"
    );

    let _ = std::fs::remove_dir_all(&_dir);
}

#[tokio::test]
async fn schedule_task_rejects_missing_or_invalid_params() {
    let (_dir, tasks) = manager("sched_invalid");
    let tool = ScheduleTaskTool::new(tasks);

    for (args, keyword) in [
        (
            json!({"prompt": "p", "when": "*/30m"}),
            "'description' is required",
        ),
        (
            json!({"description": "d", "when": "*/30m"}),
            "'prompt' is required",
        ),
        (
            json!({"description": "d", "prompt": "p"}),
            "'when' is required",
        ),
        (
            json!({"description": "长".repeat(41), "prompt": "p", "when": "*/30m"}),
            "exceeds 40 chars",
        ),
        (
            json!({"description": "d", "prompt": "p", "when": "not-a-schedule"}),
            "cannot parse",
        ),
        (
            json!({"description": "d", "prompt": "p", "when": "at:2020-01-01T00:00:00Z"}),
            "in the past",
        ),
    ] {
        let err = tool
            .execute(
                &call("schedule_task", args),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap_err();
        assert!(
            err.message.contains(keyword),
            "应报 {keyword}: {}",
            err.message
        );
    }

    let _ = std::fs::remove_dir_all(&_dir);
}

#[tokio::test]
async fn schedule_task_enforces_agent_task_cap() {
    let (_dir, tasks) = manager("sched_cap");
    let tool = ScheduleTaskTool::new(Arc::clone(&tasks));

    for i in 0..MAX_AGENT_TASKS {
        tasks
            .add_task(TaskInput {
                description: format!("预置任务 {i}"),
                ..input("占位")
            })
            .await
            .unwrap();
    }
    let err = tool
        .execute(
            &call(
                "schedule_task",
                json!({"description": "超限", "prompt": "p", "when": "*/30m"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("limit reached"),
        "应报硬顶: {}",
        err.message
    );

    let _ = std::fs::remove_dir_all(&_dir);
}

// —— list_tasks ——

#[tokio::test]
async fn list_tasks_reports_created_tasks_with_source_label() {
    let (_dir, tasks) = manager("list_tasks");
    tasks
        .add_task(TaskInput {
            description: "用户任务".into(),
            source: TaskSource::Owner,
            ..input("占位")
        })
        .await
        .unwrap();
    tasks.add_task(input("agent 任务")).await.unwrap();
    let tool = ListTasksTool::new(Arc::clone(&tasks));

    let out = tool
        .execute(
            &call("list_tasks", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["tasks"].as_array().unwrap().len(), 2);
    let text = text_of(&out);
    assert!(text.contains("2 scheduled task(s)"), "应报任务数: {text}");
    assert!(
        text.contains("source: owner"),
        "owner 来源应标注 owner: {text}"
    );
    assert!(
        text.contains("source: agent"),
        "agent 自建应标注 agent（不限 butler）: {text}"
    );

    let _ = std::fs::remove_dir_all(&_dir);
}

#[tokio::test]
async fn list_tasks_reports_empty() {
    let (_dir, tasks) = manager("list_empty");
    let tool = ListTasksTool::new(tasks);

    let out = tool
        .execute(
            &call("list_tasks", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["tasks"], json!([]));
    assert_eq!(text_of(&out), "No scheduled tasks.");

    let _ = std::fs::remove_dir_all(&_dir);
}

// —— update_task ——

#[tokio::test]
async fn update_task_changes_when_and_pauses() {
    let (_dir, tasks) = manager("update_task");
    let id = tasks.add_task(input("提醒")).await.unwrap();
    let tool = UpdateTaskTool::new(Arc::clone(&tasks));

    tool.execute(
        &call(
            "update_task",
            json!({"id": id, "description": "改标题", "when": "*/15m"}),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    let updated = tasks.get(&id).unwrap();
    assert_eq!(updated.description, "改标题");
    assert_eq!(updated.cron, "*/15m", "when 变更应生效");
    assert!(updated.next_run.is_some(), "cron 变更后应重算 next_run");

    tool.execute(
        &call("update_task", json!({"id": id, "enabled": false})),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    assert!(!tasks.get(&id).unwrap().enabled, "enabled=false 应暂停任务");
    tool.execute(
        &call("update_task", json!({"id": id, "enabled": true})),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    assert!(tasks.get(&id).unwrap().enabled, "enabled=true 应恢复任务");

    let err = tool
        .execute(
            &call(
                "update_task",
                json!({"id": "missing-id", "description": "x"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("unknown task id"),
        "未知 id 应报错: {}",
        err.message
    );

    let _ = std::fs::remove_dir_all(&_dir);
}

// —— delete_task ——

#[tokio::test]
async fn delete_task_removes_task_and_rejects_unknown() {
    let (_dir, tasks) = manager("delete_task");
    let id = tasks.add_task(input("待删除")).await.unwrap();
    let tool = DeleteTaskTool::new(Arc::clone(&tasks));

    let out = tool
        .execute(
            &call("delete_task", json!({"id": id})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["deleted"], json!(true));
    assert!(tasks.get(&id).is_none(), "删除后任务应不存在");
    assert!(tasks.list_tasks().await.is_empty());

    let err = tool
        .execute(
            &call("delete_task", json!({"id": id})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("unknown task id"),
        "重复删除应报未知 id: {}",
        err.message
    );

    let _ = std::fs::remove_dir_all(&_dir);
}
