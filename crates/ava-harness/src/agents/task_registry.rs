//! TaskRegistry — 任务生命周期管理。
//!
//! 管理任务的注册 / 完成 / 失败 / 取消，
//! 并为每个任务提供取消信号（CancellationToken），支持精确 kill。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// 任务描述与状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInfo {
    pub id: String,
    pub kind: String,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 任务完成后的最终输出（如 worker 子 Agent 的返回结果）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// 任务句柄 — 提供取消信号。
#[derive(Clone)]
pub struct TaskHandle {
    pub id: String,
    cancel_tx: watch::Sender<bool>,
}

impl TaskHandle {
    /// 请求取消。
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    /// 取消信号（watch receiver，值为 true 表示已取消）。
    pub fn cancelled(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }
}

/// 任务注册表。
#[derive(Clone, Default)]
pub struct TaskRegistry {
    tasks: Arc<Mutex<HashMap<String, TaskInfo>>>,
    /// 运行中任务的取消句柄：`cancel_task` / `cancel_all` 据此发送取消信号，
    /// 使持有 receiver 的后台任务真实中止（仅改状态字段无法停止执行中的任务）。
    handles: Arc<Mutex<HashMap<String, TaskHandle>>>,
    /// per-task 完成通知（P1-3）：终态转移时发送一次的唤醒信号（`()` 无负载）。
    /// 状态以 `tasks` 表为准（订阅者先查状态再等通知，迟到订阅首查即得终态，
    /// 无错过唤醒窗口）；sender 永不清理，与 tasks 表同寿命。
    done: Arc<Mutex<HashMap<String, watch::Sender<()>>>>,
    seq: Arc<Mutex<u64>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个新任务，返回 id + 句柄。
    ///
    /// 注册表内部同时保留句柄副本，供 `cancel_task` 按 id 发送取消信号。
    pub fn register(&self, kind: &str) -> (String, TaskHandle) {
        let mut seq = self.seq.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *seq += 1;
        let id = format!("task-{seq}");
        let (tx, _) = watch::channel(false);
        let (done_tx, _) = watch::channel(());
        let info = TaskInfo { id: id.clone(), kind: kind.to_string(), status: TaskStatus::Running, error: None, output: None };
        self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id.clone(), info);
        let handle = TaskHandle { id: id.clone(), cancel_tx: tx };
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id.clone(), handle.clone());
        self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id.clone(), done_tx);
        (id, handle)
    }

    /// 订阅任务完成通知（P1-3）。
    ///
    /// 终态转移（completed / failed / cancelled）时发送一次；无负载，接收方
    /// 收到唤醒后回查 [`TaskRegistry::get`] 取终态。任务不存在返回 `None`。
    pub fn done_watch(&self, id: &str) -> Option<watch::Receiver<()>> {
        self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(id).map(watch::Sender::subscribe)
    }

    /// 终态唤醒：向 per-task 完成通道发送信号（无订阅者时静默——迟到的
    /// 订阅者由调用方先查状态即得终态，不依赖本信号）。
    fn notify_done(&self, id: &str) {
        if let Some(tx) = self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(id) {
            let _ = tx.send(());
        }
    }

    /// 标记完成（终态，清理取消句柄）。
    pub fn complete(&self, id: &str) {
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id);
        if let Some(info) = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(id) {
            info.status = TaskStatus::Completed;
        }
        self.notify_done(id);
    }

    /// 标记完成并保存最终输出（终态，清理取消句柄）。
    pub fn complete_with_output(&self, id: &str, output: String) {
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id);
        if let Some(info) = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(id) {
            info.status = TaskStatus::Completed;
            info.output = Some(output);
        }
        self.notify_done(id);
    }

    /// 标记失败（终态，清理取消句柄）。
    pub fn fail(&self, id: &str, error: String) {
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id);
        if let Some(info) = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(id) {
            info.status = TaskStatus::Failed;
            info.error = Some(error);
        }
        self.notify_done(id);
    }

    /// 取消单个任务：发送取消信号（运行中的任务经 watch 通道收到后尽快退出）
    /// 并标记 Cancelled。
    pub fn cancel_task(&self, id: &str) {
        if let Some(handle) = self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id) {
            handle.cancel();
        }
        if let Some(info) = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(id) {
            info.status = TaskStatus::Cancelled;
        }
        self.notify_done(id);
    }

    /// 查询单个任务。
    pub fn get(&self, id: &str) -> Option<TaskInfo> {
        self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(id).cloned()
    }

    /// 列出所有任务。
    pub fn list(&self) -> Vec<TaskInfo> {
        self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().cloned().collect()
    }

    /// 取消所有运行中任务（会话结束统一清理）。
    ///
    /// 对每个运行中任务发送取消信号并标记 Cancelled，使后台任务尽快退出。
    pub fn cancel_all(&self) {
        let ids: Vec<String> = {
            let tasks = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            tasks
                .values()
                .filter(|i| i.status == TaskStatus::Running)
                .map(|i| i.id.clone())
                .collect()
        };
        for id in ids {
            self.cancel_task(&id);
        }
    }
}