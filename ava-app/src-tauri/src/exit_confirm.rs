//! 退出确认（设计 §5.10 收尾）：主窗口关闭时若但ler 台账仍有非终态 worker，
//! 弹确认对话框——总管家进程随窗口销毁而终止（sidecar 由 `Destroyed` 事件
//! 停止），worker 会话会被中断，必须经用户确认。
//!
//! 台账读取（UX 报告缺陷⑭ 分区化后）：登录态边车将 roster.json 写入
//! `users/<uid>/butler/`，壳进程无登录态上下文（current_user 在边车进程
//! 内，token 在前端）——扫描全部用户分区 + 机器级旧路径（未登录回退 /
//! 迁移前遗留），任一存在非终态 worker 即拦截。多用户机器上他用户的残留
//! 在途条目会多弹一次确认，属保守方向（fail-safe）。
//!
//! 台账缺失 / 损坏 / 无活跃 worker 一律直接放行（fail-open，不阻塞正常
//! 退出）。指针投影，D4：状态权威在 transcript，此处只做存在性判断。

use serde::Deserialize;
use tauri::Manager;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// roster.json 中 worker 状态的最小快照（只取 status 字段）。
#[derive(Deserialize)]
struct RosterSnapshot {
    #[serde(default)]
    workers: Vec<WorkerSnapshot>,
}

#[derive(Deserialize)]
struct WorkerSnapshot {
    #[serde(default)]
    status: String,
}

/// 单个台账文件中是否存在非终态 worker（Provisioning / Queued / Running）。
fn roster_has_active(path: &std::path::Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(roster) = serde_json::from_str::<RosterSnapshot>(&raw) else {
        return false;
    };
    roster
        .workers
        .iter()
        .any(|w| matches!(w.status.as_str(), "Provisioning" | "Queued" | "Running"))
}

/// 台账中是否存在非终态 worker：扫机器级旧路径 + 全部用户分区。
fn has_active_workers() -> bool {
    let data_dir = ava_harness::transcript::data_dir();
    // 机器级旧路径：未登录回退（partition_dir_or fallback）/ 迁移前遗留。
    if roster_has_active(&data_dir.join("butler").join("roster.json")) {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(data_dir.join("users")) else {
        return false;
    };
    entries.flatten().any(|e| roster_has_active(&e.path().join("butler").join("roster.json")))
}

/// 主窗口 CloseRequested 处理：有活跃 worker 时拦截关闭，后台线程弹确认框
/// （blocking_show 不可在主事件线程调用）；确认退出则 destroy（触发
/// `Destroyed` → sidecar 停止），取消则保持窗口。
pub fn on_main_close_requested(
    app: &tauri::AppHandle,
    api: &tauri::CloseRequestApi,
) {
    if !has_active_workers() {
        return;
    }
    api.prevent_close();
    let app = app.clone();
    std::thread::spawn(move || {
        let confirmed = app
            .dialog()
            .message("总管家仍有 worker 会话在运行，退出将中断它们。确定退出吗？")
            .title("退出确认")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancel)
            .blocking_show();
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        if confirmed {
            eprintln!("[exit] 用户确认退出：存在活跃 worker 的主窗口销毁");
            let _ = window.destroy();
        }
        // 取消：窗口保持原状（prevent_close 已保持，无需额外动作）。
    });
}
