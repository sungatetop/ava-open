fn main() {
    // 声明 app 命令以自动生成 `allow-$command` / `deny-$command` 权限。
    // 一旦存在 app ACL 清单，所有 app 命令调用（含主窗口）都必须经 capability 放行，
    // 因此此列表必须与 lib.rs `generate_handler!` 保持同步：
    // 新增命令时需同步更新 capabilities/default.json（主窗口）与
    // capabilities/browser-webviews.json（远程页面仅放行桥回调命令）。
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "greet",
            "browser_log",
            "browser_command_result",
            "browser_eval",
            "browser_navigate",
            "browser_reload",
            "browser_element_picked",
            "browser_page_state_changed",
            "set_browser_element_picker",
            "install_browser_new_tab_bridge",
            "open_browser_tab",
            "close_browser_tab",
            "reload_browser_tab",
            "go_back_browser_tab",
            "go_forward_browser_tab",
            "save_browser_screenshot",
            "save_browser_snapshot",
            "copy_to_workspace",
            "read_file_base64",
            "set_keep_awake",
            "get_keep_awake",
            "stop_sidecar",
        ])),
    )
    .expect("failed to run tauri-build");
}
