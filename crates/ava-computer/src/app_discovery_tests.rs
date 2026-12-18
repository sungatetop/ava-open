//! `app_discovery` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn window(pid: u32, title: &str, exe: Option<&str>) -> AppWindow {
    AppWindow {
        hwnd: 0,
        pid,
        title: title.to_string(),
        exe_path: exe.map(str::to_string),
    }
}

#[test]
fn derive_app_id_lowercases_and_folds_separators() {
    // 输入用 Unix 风格路径：Windows 反斜杠在 Unix 不是 Path 分隔符，
    // file_stem 语义会整串化；正斜杠在两平台解析一致。
    assert_eq!(
        derive_app_id(Some("/usr/bin/notepad++/notepad++.exe"), "unknown"),
        "notepad"
    );
    assert_eq!(
        derive_app_id(Some("/opt/apps/Code - Insiders.exe"), "unknown"),
        "code-insiders"
    );
    assert_eq!(
        derive_app_id(Some("/usr/bin/applicationframehost.exe"), "unknown"),
        "applicationframehost"
    );
}

#[test]
fn derive_app_id_falls_back_when_path_missing() {
    assert_eq!(derive_app_id(None, "unknown"), "unknown");
    assert_eq!(derive_app_id(Some(""), "unknown"), "unknown");
    // 文件名整体非字母数字（如 `___`）时折叠为空，回退 fallback。
    assert_eq!(derive_app_id(Some("/tmp/___"), "unknown"), "unknown");
}

#[test]
fn group_apps_merges_windows_of_same_exe() {
    let apps = group_apps(vec![
        window(100, "a.txt - 记事本", Some("/usr/bin/notepad.exe")),
        window(200, "b.txt - 记事本", Some("/usr/bin/notepad.exe")),
        window(300, "Code", Some("/opt/Code.exe")),
    ]);
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0].app_id, "code");
    assert_eq!(apps[0].windows.len(), 1);
    assert_eq!(apps[1].app_id, "notepad");
    assert_eq!(apps[1].windows.len(), 2);
    assert_eq!(apps[1].pid, 100);
    assert_eq!(apps[1].process_name, "notepad.exe");
}

#[test]
fn group_apps_keeps_distinct_apps_from_different_executables() {
    let apps = group_apps(vec![
        window(1, "Code", Some("/opt/A/Code.exe")),
        window(2, "Other", Some("/opt/B/Other.exe")),
    ]);
    assert_eq!(
        apps.iter()
            .map(|app| app.app_id.as_str())
            .collect::<Vec<_>>(),
        vec!["code", "other"]
    );
}

#[test]
fn group_apps_groups_windows_without_exe_under_unknown() {
    // 取不到 exe_path（受保护进程）的窗口统一归入 `unknown` 应用。
    let apps = group_apps(vec![window(1, "Same", None), window(2, "Same", None)]);
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].app_id, "unknown");
    assert_eq!(apps[0].exe_path, None);
    assert_eq!(apps[0].windows.len(), 2);
}

#[test]
fn apps_json_reports_window_counts() {
    let apps = group_apps(vec![
        window(1, "a - 记事本", Some("/usr/bin/notepad.exe")),
        window(2, "b - 记事本", Some("/usr/bin/notepad.exe")),
    ]);
    let value = apps_json(&apps);
    assert_eq!(value["app_count"], 1);
    assert_eq!(value["apps"][0]["app_id"], "notepad");
    assert_eq!(value["apps"][0]["window_count"], 2);
    assert_eq!(value["apps"][0]["title"], "a - 记事本");
}

#[test]
fn apps_json_empty_list() {
    let value = apps_json(&[]);
    assert_eq!(value["app_count"], 0);
    assert!(value["apps"].as_array().is_some_and(Vec::is_empty));
}
