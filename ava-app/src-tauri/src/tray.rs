//! 系统托盘：常驻托盘图标 + 菜单（显示窗口 / 退出）。
//!
//! 职责：
//! 1. 启动时创建系统托盘图标（复用应用窗口图标），左键单击恢复主窗口。
//! 2. 菜单「显示窗口」显示并聚焦主窗口；「退出」销毁主窗口走正常退出链路
//!    （`Destroyed` 事件回收边车，见 lib.rs 的 on_window_event）。
//! 3. 应用「最小化到托盘」时窗口被隐藏（非销毁），进程与边车保持存活。

use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Manager,
};

/// 创建系统托盘。在 `setup` 阶段调用一次。
pub fn create_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_i = MenuItem::with_id(app, "show", "显示窗口", true, None::<&str>)?;
    let show_butler_i = MenuItem::with_id(app, "show_butler", "显示总管家", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_i, &show_butler_i, &quit_i])?;

    let mut builder = TrayIconBuilder::with_id("ava-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "show_butler" => show_butler_window(app),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键单击恢复主窗口（Windows 上 launcher 事件对应左键单击）。
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// 显示并聚焦主窗口（若已最小化则还原）。
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// 显示并聚焦总管家悬浮窗（§5.9：窗口随应用常驻创建，隐藏态由托盘唤出）。
fn show_butler_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("butler") {
        let _ = win.show();
        let _ = win.set_focus();
    }
}

/// 退出应用：销毁主窗口 → `Destroyed` 事件回收边车 → 应用退出。
fn quit(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.destroy();
    }
}
