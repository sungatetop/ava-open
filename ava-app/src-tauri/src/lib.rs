// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
mod browser;
mod exit_confirm;
mod keep_awake;
mod resources;
mod sidecar;
mod tray;
mod workspace;

use std::sync::Arc;

use tauri::Manager;

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// 保持电脑唤醒开关（阻止系统睡眠，允许息屏）。
#[tauri::command]
fn set_keep_awake(enabled: bool) -> Result<(), String> {
    keep_awake::set_enabled(enabled)
}

#[tauri::command]
fn get_keep_awake() -> bool {
    keep_awake::is_enabled()
}

/// 停止 ava-server 边车（安装更新前调用）。
///
/// Tauri updater 在 Windows 上是 `ShellExecuteW(NSIS 安装器)` 后直接
/// `std::process::exit(0)`，**不会**触发窗口 `Destroyed`，因此边车若不在此显式
/// 停止，`ava-server.exe` / `ava-daemon.exe` 会继续占用安装目录内的 exe，NSIS
/// 覆盖文件失败 → 安装中止。前端在 `update.install()` 前调用本命令。
///
/// 同步阻塞至边车及其子进程树完全退出（最长约8 秒），确保安装器启动时文件已释放。
#[tauri::command]
fn stop_sidecar(sidecar: tauri::State<'_, Arc<sidecar::Sidecar>>) {
    sidecar.stop();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 边车端口：优先读环境变量 AVA_SERVER_PORT（调试脚本注入），否则默认 8765。
    let port = std::env::var("AVA_SERVER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(sidecar::DEFAULT_PORT);
    let sidecar = Arc::new(sidecar::Sidecar::new(port));

    tauri::Builder::default()
        // 单实例守卫：必须是第一个注册的插件（官方约定，确保唤醒事件最先被处理）。
        // 第二进程启动时把参数投递给首实例后立即退出；本回调在**首实例**中执行，
        // 负责把已有主窗口带到前台（最小化在托盘时恢复并聚焦）。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(sidecar.clone())
        .setup(move |app| {
            // 主窗口初始定位：按所在显示器**可用工作区**（已排除任务栏）钳制尺寸
            // 并居中。配置尺寸（1420×900 逻辑像素）在 125% 缩放的 1080p 屏上会
            // 超出可用高度，导致底部被任务栏遮挡；此处统一收缩到工作区内。
            if let Some(win) = app.get_webview_window("main") {
                // 取窗口当前所在显示器；虚拟屏/远程桌面拿不到时回退主显示器。
                let monitor = win
                    .current_monitor()
                    .ok()
                    .flatten()
                    .or_else(|| win.primary_monitor().ok().flatten());
                if let Some(monitor) = monitor {
                    // 工作区与窗口尺寸统一换算成逻辑像素再比较（配置尺寸为逻辑像素）。
                    const EDGE: f64 = 8.0;
                    let area = monitor.work_area();
                    let scale = monitor.scale_factor();
                    let avail_w = area.size.width as f64 / scale;
                    let avail_h = area.size.height as f64 / scale;
                    let cur = win
                        .inner_size()
                        .map(|s| (s.width as f64 / scale, s.height as f64 / scale))
                        .unwrap_or((1420.0, 900.0));
                    let width = cur.0.min(avail_w - EDGE * 2.0).max(320.0);
                    let height = cur.1.min(avail_h - EDGE * 2.0).max(240.0);
                    let _ = win.set_size(tauri::LogicalSize::new(width, height));
                    // 在工作区内居中（物理坐标，工作区原点可能不在主屏 (0,0)）。
                    let x = area.position.x as f64 + (area.size.width as f64 - width * scale) / 2.0;
                    let y =
                        area.position.y as f64 + (area.size.height as f64 - height * scale) / 2.0;
                    let _ = win.set_position(tauri::PhysicalPosition::new(
                        x.round() as i32,
                        y.round() as i32,
                    ));
                }
            }

            // 首次运行：把随包分发的内置技能 / 插件复制到用户数据目录。
            resources::seed_builtin(app);

            // 恢复持久化的「保持电脑唤醒」状态。
            keep_awake::restore();

            // 创建系统托盘（图标 + 显示窗口/退出菜单）。
            if let Err(e) = tray::create_tray(app) {
                eprintln!("[tray] 创建系统托盘失败: {e}");
            }

            // 拉起 ava-server 边车（日志落 <data_dir>/logs/ava-server.log）。
            let sc = sidecar.clone();
            let app_handle = app.handle().clone();
            std::thread::spawn(move || {
                if let Err(e) = sc.start(&app_handle) {
                    eprintln!("[sidecar] 启动失败: {e}");
                    return;
                }
                if !sidecar::wait_ready(port, std::time::Duration::from_secs(15)) {
                    eprintln!("[sidecar] ava-server 未在预期时间内就绪 (port={port})");
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // 退出确认（§5.10）：主窗口关闭且但ler 台账有活跃 worker 时拦截，
            // 经确认对话框放行/取消（确认后 destroy 仍走 Destroyed 分支停边车）。
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    exit_confirm::on_main_close_requested(window.app_handle(), api);
                }
            }
            if let tauri::WindowEvent::Destroyed = event {
                // 仅主窗口销毁走退出链路（此前任一窗口销毁即停边车，管家窗被销毁
                // 会误伤主窗口）。主窗口销毁后必须一并销毁管家悬浮窗并显式退出：
                // 管家窗是独立顶层窗口，残留会让进程继续存活（表现为「主窗口已
                // 退出，管家窗口还在」）。管家窗销毁会再次触发本分支，按 label
                // 跳过，不会重入。
                if window.label() == "main" {
                    let app = window.app_handle();
                    let sc = app.state::<Arc<sidecar::Sidecar>>().inner();
                    sc.stop();
                    if let Some(butler) = app.get_webview_window("butler") {
                        let _ = butler.destroy();
                    }
                    app.exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            greet,
            browser::browser_log,
            browser::browser_command_result,
            browser::browser_eval,
            browser::browser_get_url,
            browser::browser_navigate,
            browser::browser_reload,
            browser::browser_element_picked,
            browser::browser_page_state_changed,
            browser::set_browser_element_picker,
            browser::install_browser_new_tab_bridge,
            browser::open_browser_tab,
            browser::close_browser_tab,
            browser::reload_browser_tab,
            browser::go_back_browser_tab,
            browser::go_forward_browser_tab,
            browser::save_browser_screenshot,
            browser::save_browser_snapshot,
            workspace::copy_to_workspace,
            workspace::read_file_base64,
            set_keep_awake,
            get_keep_awake,
            stop_sidecar,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
