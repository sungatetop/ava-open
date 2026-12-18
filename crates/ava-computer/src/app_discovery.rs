//! 应用发现（Windows / macOS）：枚举可见顶层窗口，按可执行文件归组为应用。
//!
//! `ListApps` 工具的唯一数据来源，**不遍历 UIA/AX 树**（保持轻量、免审批）：
//! - Windows：`EnumWindows` + `IsWindowVisible` + `GetWindowThreadProcessId` +
//!   `QueryFullProcessImageNameW`（`docs/ava-computer/decisions/adr-001-listapps-app-discovery.md`）；
//! - macOS：`CGWindowListCopyWindowInfo` + `proc_pidpath`（`docs/ava-computer/
//!   solutions/macos-ax-backend-plan.md` M1）。
//!
//! 归组规则见 [`group_apps`]：同一 `exe_path` 派生的 `app_id` 归一为一个应用，
//! `pid` 只作消歧字段（对齐 dsh 的 application-identity 思路）。`AppWindow.hwnd`
//! 在 Windows 承载 `HWND`，在 macOS 承载 `CGWindowID`——语义统一为「窗口身份 id」。

#[cfg(windows)]
use std::collections::HashMap;
use std::path::Path;

use serde_json::json;
use serde_json::Value;

use crate::app_identity::{normalize_app_key, AppIdentity, UNKNOWN_APP_KEY};

/// 一个已枚举的可见顶层窗口（纯数据，便于归组与单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppWindow {
    /// 原生窗口身份 id（Windows `HWND` / macOS `CGWindowID` 的 `isize` 形态）。
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe_path: Option<String>,
}

/// 归组后的一个应用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppEntry {
    /// 稳定应用标识（由可执行文件名派生，如 `notepad` / `code-insiders`）。
    pub app_id: String,
    /// 首个窗口标题（代表窗口）。
    pub title: String,
    /// 首个窗口所属进程 PID（消歧用，非身份键）。
    pub pid: u32,
    /// 可执行文件名（含扩展名）。
    pub process_name: String,
    /// 可执行文件完整路径（受保护进程可能取不到）。
    pub exe_path: Option<String>,
    /// 该应用的全部可见顶层窗口。
    pub windows: Vec<AppWindow>,
}

/// 由可执行文件路径派生稳定应用标识：小写化，非字母数字折叠为单个 `-`。
///
/// 例：`C:\...\Code - Insiders.exe` → `code-insiders`；取不到路径时回退
/// `fallback`（通常为 `unknown`）。
pub(crate) fn derive_app_id(exe_path: Option<&str>, fallback: &str) -> String {
    let stem = exe_path
        .and_then(|path| Path::new(path).file_stem())
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or(fallback);
    let mut id = String::new();
    let mut pending_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !id.is_empty() {
                id.push('-');
            }
            pending_dash = false;
            id.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if id.is_empty() {
        "unknown".to_string()
    } else {
        id
    }
}

/// 可执行文件名（含扩展名）；取不到时回退 `unknown`。
fn process_name_of(exe_path: Option<&str>) -> String {
    exe_path
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("unknown")
        .to_string()
}

/// 按 `app_id` 归组窗口：同 exe 的多个窗口归一为一个应用，结果按 `app_id` 排序。
pub(crate) fn group_apps(windows: Vec<AppWindow>) -> Vec<AppEntry> {
    let mut apps: Vec<AppEntry> = Vec::new();
    for window in windows {
        let process_name = process_name_of(window.exe_path.as_deref());
        let app_id = derive_app_id(window.exe_path.as_deref(), "unknown");
        match apps.iter_mut().find(|app| app.app_id == app_id) {
            Some(app) => {
                if app.exe_path.is_none() {
                    app.exe_path.clone_from(&window.exe_path);
                }
                app.windows.push(window);
            }
            None => apps.push(AppEntry {
                app_id,
                title: window.title.clone(),
                pid: window.pid,
                process_name,
                exe_path: window.exe_path.clone(),
                windows: vec![window],
            }),
        }
    }
    apps.sort_by(|left, right| left.app_id.cmp(&right.app_id));
    apps
}

/// 序列化为工具输出（模型面）：`{ app_count, apps: [{ app_id, title, pid, process_name, exe_path, window_count }] }`。
pub(crate) fn apps_json(apps: &[AppEntry]) -> Value {
    let items: Vec<Value> = apps
        .iter()
        .map(|app| {
            // UWP 标注（ADR-011 D5）：让模型在规划阶段就知道该应用需要坐标路径，
            // 避免先花多轮快照才发现语义路径走不通。
            let uwp = app.process_name.eq_ignore_ascii_case(UWP_HOST_EXE);
            json!({
                "app_id": app.app_id,
                "title": app.title,
                "pid": app.pid,
                "process_name": app.process_name,
                "exe_path": app.exe_path,
                "window_count": app.windows.len(),
                "uwp": uwp,
            })
        })
        .collect();
    json!({ "app_count": apps.len(), "apps": items })
}

/// 枚举并归组当前可见应用（专用线程内执行平台枚举，外层统一超时）。
pub(crate) async fn list_apps() -> Result<Vec<AppEntry>, String> {
    crate::blocking::run_blocking(|| Ok(group_apps(enumerate_windows()?))).await
}

/// `EnumWindows` 回调收集用原始窗口（尚未解析进程路径）。
#[cfg(windows)]
struct RawWindow {
    hwnd: isize,
    pid: u32,
    title: String,
}

/// 枚举可见顶层窗口并解析所属进程可执行文件路径（分平台实现入口）。
pub(crate) fn enumerate_windows() -> Result<Vec<AppWindow>, String> {
    #[cfg(windows)]
    {
        enumerate_windows_windows()
    }
    #[cfg(target_os = "macos")]
    {
        enumerate_windows_macos()
    }
}

/// Windows：`EnumWindows` 枚举可见、非最小化、有标题的顶层窗口。
#[cfg(windows)]
fn enumerate_windows_windows() -> Result<Vec<AppWindow>, String> {
    use windows_sys::Win32::Foundation::BOOL;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows;

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` 由本函数下方以 `Vec<RawWindow>` 指针传入，回调期间有效。
        let windows = unsafe { &mut *(lparam as *mut Vec<RawWindow>) };
        if let Some(window) = unsafe { describe_window(hwnd) } {
            windows.push(window);
        }
        TRUE
    }

    let self_pid = std::process::id();
    let mut raw: Vec<RawWindow> = Vec::new();
    // SAFETY: 回调签名与 WNDENUMPROC 一致，lparam 指向栈上 `raw`，调用期间存活。
    let ok = unsafe { EnumWindows(Some(collect), &mut raw as *mut Vec<RawWindow> as LPARAM) };
    if ok == 0 {
        return Err("EnumWindows failed".to_string());
    }
    raw.retain(|window| window.pid != self_pid);
    let mut exe_cache: HashMap<u32, Option<String>> = HashMap::new();
    Ok(raw
        .into_iter()
        .map(|window| {
            let exe_path = exe_cache
                .entry(window.pid)
                .or_insert_with(|| query_process_exe(window.pid))
                .clone();
            AppWindow {
                hwnd: window.hwnd,
                pid: window.pid,
                title: window.title,
                exe_path,
            }
        })
        .collect())
}

/// macOS：`CGWindowListCopyWindowInfo` 枚举在屏的普通层窗口。
///
/// 与 Windows 版的语义对齐与差异（macOS AX 后端 M1）：
/// - `layer != 0`（Dock/菜单栏/状态项等特殊层）与 `on_screen == false` 的窗口
///   排除；最小化窗口不在 on-screen 列表，等价于 Windows 的 `IsIconic` 排除；
/// - **保留空标题窗口**：`kCGWindowName` 需屏幕录制权限，无权限时标题缺失是
///   常态而非异常，按 Windows 的「无标题即排除」会漏掉全部窗口；
/// - `hwnd` 承载 `CGWindowID`（供窗口级截图 `CGWindowListCreateImage` 使用）。
#[cfg(target_os = "macos")]
fn enumerate_windows_macos() -> Result<Vec<AppWindow>, String> {
    let self_pid = std::process::id();
    let infos = crate::ax_api::copy_window_infos()?;
    Ok(infos
        .into_iter()
        .filter(|info| info.pid != 0 && info.pid != self_pid)
        .filter(|info| info.layer == 0 && info.on_screen)
        .map(|info| AppWindow {
            // CGWindowID 为 u32，isize 形态与 Windows HWND 对齐。
            hwnd: info.window_id as isize,
            pid: info.pid,
            title: info.title.unwrap_or_default(),
            // proc_pidpath 为轻量内核调用，同进程多窗口重复调用开销可忽略。
            exe_path: query_process_exe(info.pid),
        })
        .collect())
}

/// UWP 宿主进程名（`ApplicationFrameHost.exe`）：UWP/MSIX 应用的窗口由该进程承载，
/// 真实内容在独立的 `Windows.UI.Core.CoreWindow` 子窗口里（ADR-011）。
pub(crate) const UWP_HOST_EXE: &str = "applicationframehost.exe";

/// 判断窗口是否由 UWP 宿主进程承载。
#[cfg(windows)]
pub(crate) fn is_uwp_host(window: &AppWindow) -> bool {
    window
        .exe_path
        .as_deref()
        .and_then(|path| std::path::Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .map(|name| name.eq_ignore_ascii_case(UWP_HOST_EXE))
        .unwrap_or(false)
}

/// 枚举指定窗口的 `Windows.UI.Core.CoreWindow` 子窗口（UWP 内容穿透，ADR-011）。
///
/// UWP 应用的 UI 树结构是「宿主 Window → 空 Pane → [跨窗口边界] CoreWindow」，
/// Control 视图遍历不跨越这个边界，因此必须先用 `EnumChildWindows` 找到
/// CoreWindow 的 HWND，再以它为遍历起点。
///
/// 返回空表示该窗口不是 UWP 结构（或 CoreWindow 尚未创建）。
#[cfg(windows)]
pub(crate) fn find_uwp_core_window(parent: isize) -> Option<isize> {
    use windows_sys::Win32::Foundation::BOOL;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumChildWindows;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` 由本函数下方以 `Option<isize>` 指针传入，回调期间有效。
        let found = unsafe { &mut *(lparam as *mut Option<isize>) };
        let mut buffer = [0u16; 256];
        // SAFETY: buffer 容量足够容纳窗口类名。
        let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len > 0 {
            let class = String::from_utf16_lossy(&buffer[..len as usize]);
            if class == "Windows.UI.Core.CoreWindow" {
                *found = Some(hwnd as isize);
                return 0; // 找到即停止枚举。
            }
        }
        TRUE
    }

    let mut found: Option<isize> = None;
    // SAFETY: 回调签名与 WNDENUMPROC 一致，lparam 指向栈上 `found`，调用期间存活。
    unsafe {
        EnumChildWindows(
            parent as HWND,
            Some(collect),
            &mut found as *mut Option<isize> as LPARAM,
        )
    };
    found
}

/// 读取单个窗口的可见性/标题/所属进程（不满足可交互条件时返回 None）。
///
/// # Safety
/// 调用方须保证 `hwnd` 是 `EnumWindows` 回调给出的有效窗口句柄。
#[cfg(windows)]
unsafe fn describe_window(hwnd: windows_sys::Win32::Foundation::HWND) -> Option<RawWindow> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    // SAFETY: hwnd 来自 EnumWindows 回调，系统保证其在回调用期间有效。
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return None;
    }
    // 最小化窗口的 `IsWindowVisible` 仍返回 TRUE（它检查的是 `WS_VISIBLE` 样式位，
    // 最小化只是把窗口移出屏幕），因此必须额外用 `IsIconic` 排除——否则候选标题
    // 列表会混入不可截图的窗口，误导模型选择（与 `window_capture` 的拒绝逻辑一致）。
    // SAFETY: 同上，只读窗口状态。
    if unsafe { IsIconic(hwnd) } != 0 {
        return None;
    }
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize + 1];
    // SAFETY: buffer 容量为 length + 1，足够容纳标题与结尾 NUL。
    let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if copied <= 0 {
        return None;
    }
    buffer.truncate(copied as usize);
    let title = String::from_utf16_lossy(&buffer);
    let mut pid = 0u32;
    // SAFETY: pid 指向栈上 u32，调用写入所属进程 PID。
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 {
        return None;
    }
    Some(RawWindow {
        hwnd: hwnd as isize,
        pid,
        title,
    })
}

/// 进程 pid → 规范化应用授权键（取不到 exe 时回退 [`UNKNOWN_APP_KEY`]）。
///
/// 供 `UiAction` 由 ref 登记项的 pid 反查应用身份（ADR-003 D5）。
/// Windows 由 UIA 后端使用；macOS 由 `ui_action_tool` 授权判定使用（AX 后端）。
pub(crate) fn app_key_of_pid(pid: u32) -> String {
    identity_of_pid(pid).app_key
}

/// 进程 pid → 应用授权身份（`app_id` + `app_key` + exe 路径）。
///
/// 供审批目标识别由 ref 登记项的 pid 反查应用身份（ADR-018 D2）；exe 取不到
/// （如更高完整性级别进程）时各项回退 [`UNKNOWN_APP_KEY`] / 空串。
pub(crate) fn identity_of_pid(pid: u32) -> AppIdentity {
    identity_of_exe(query_process_exe(pid).as_deref())
}

/// 窗口标题 → 应用授权身份（精确匹配，大小写不敏感）。
///
/// 供审批目标识别在既无 `app_id` 也无 ref pid 时兜底（ADR-018 D2）。
pub(crate) fn identity_of_window_title(title: &str) -> Option<AppIdentity> {
    let want = title.trim();
    if want.is_empty() {
        return None;
    }
    enumerate_windows()
        .ok()?
        .into_iter()
        .find(|window| window.title.eq_ignore_ascii_case(want))
        .map(|window| identity_of_exe(window.exe_path.as_deref()))
}

/// exe 路径 → 应用授权身份（取不到时回退 [`UNKNOWN_APP_KEY`] / 空串）。
fn identity_of_exe(exe_path: Option<&str>) -> AppIdentity {
    match exe_path {
        Some(path) => AppIdentity {
            app_id: derive_app_id(Some(path), UNKNOWN_APP_KEY),
            app_key: normalize_app_key(path),
            exe_path: path.to_string(),
        },
        None => AppIdentity {
            app_id: UNKNOWN_APP_KEY.to_string(),
            app_key: UNKNOWN_APP_KEY.to_string(),
            exe_path: String::new(),
        },
    }
}

/// `app_id` → 规范化应用授权键（按 `app_id` 归组可见窗口取 exe 路径）。
///
/// 供 `UiSnapshot` 以 `app_id` 定向时做 consent 校验（ADR-003 D5）；无匹配窗口
/// 返回 `None`（由调用方继续走原有"应用不存在"错误路径）。macOS 待 AX 后端
/// M2 接入，在此之前 macOS 编译下暂无调用方。
pub(crate) fn app_key_of_app_id(app_id: &str) -> Option<String> {
    resolve_app_identity(app_id).map(|identity| identity.app_key)
}

/// `app_id` → 该应用当前可见的全部窗口（按 [`derive_app_id`] 归组，双平台共用）。
///
/// `UiSnapshot`/`UiAction` 以 `app_id` 定向时由 UIA/AX 后端调用；无可见窗口时
/// 返回引导性错误（提示先调 ListApps 或改用 `desktop` 目标）。
pub(crate) fn resolve_app_windows(app_id: &str, self_pid: u32) -> Result<Vec<AppWindow>, String> {
    let want = app_id.trim().to_ascii_lowercase();
    let windows: Vec<AppWindow> = enumerate_windows()?
        .into_iter()
        .filter(|window| window.pid != self_pid)
        .filter(|window| derive_app_id(window.exe_path.as_deref(), "unknown") == want)
        .collect();
    if windows.is_empty() {
        return Err(format!(
            "no visible window found for app_id '{app_id}'. Call ListApps to get valid app ids, or use target 'desktop'."
        ));
    }
    Ok(windows)
}

/// `app_id` → 应用授权身份（`app_key` + exe 路径），供审批「总是允许此应用」
/// 与免批判定共用（ADR-003 D7/D8）。无匹配窗口返回 `None`。
pub(crate) fn resolve_app_identity(app_id: &str) -> Option<crate::app_identity::AppIdentity> {
    let want = app_id.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    enumerate_windows().ok()?.into_iter().find_map(|window| {
        if derive_app_id(window.exe_path.as_deref(), "unknown") != want {
            return None;
        }
        let (app_key, exe_path) = match window.exe_path.as_deref() {
            Some(path) => (
                crate::app_identity::normalize_app_key(path),
                path.to_string(),
            ),
            None => (
                crate::app_identity::UNKNOWN_APP_KEY.to_string(),
                String::new(),
            ),
        };
        Some(crate::app_identity::AppIdentity {
            app_id: want.clone(),
            app_key,
            exe_path,
        })
    })
}

/// `app_id` / 窗口标题 → 单个窗口身份 id（`float` 形态），供窗口级截图定位。
///
/// `app_id` 优先（大小写不敏感，按 [`derive_app_id`] 归组）；无 `app_id` 时按标题
/// 大小写不敏感子串匹配。多命中时优先当前前台窗口，否则取枚举首个。返回
/// `(hwnd, 用于结果描述的目标说明)`。Windows 由 UIA 后端、macOS 由 AX 后端
/// （M4 截图/预览）共用。
pub(crate) fn resolve_window_handle(
    window_title: Option<&str>,
    app_id: Option<&str>,
) -> Result<(isize, String), String> {
    let windows = enumerate_windows()?;
    let want_app = app_id
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty());
    let want_title = window_title
        .map(|title| title.trim().to_ascii_lowercase())
        .filter(|title| !title.is_empty());

    let matched: Vec<&AppWindow> = match (want_app.as_deref(), want_title.as_deref()) {
        (Some(app), _) => windows
            .iter()
            .filter(|window| derive_app_id(window.exe_path.as_deref(), "unknown") == app)
            .collect(),
        (None, Some(title)) => windows
            .iter()
            .filter(|window| window.title.to_lowercase().contains(title))
            .collect(),
        (None, None) => {
            return Err(
                "window capture: provide either 'app_id' or 'window_title' to pick a window"
                    .to_string(),
            );
        }
    };

    if matched.is_empty() {
        let wanted = want_app
            .clone()
            .unwrap_or_else(|| want_title.clone().unwrap_or_default());
        // 命中失败时回列可见窗口，避免模型盲目重试。
        let available: Vec<String> = windows
            .iter()
            .take(15)
            .map(|window| format!("'{}'", window.title))
            .collect();
        return Err(format!(
            "no visible window matches '{wanted}'. Note: window titles are each app's own (often \
             English, e.g. 'Untitled - Notepad'), so localized names may not match; call ListApps \
             and pass 'app_id' instead, or pick window_title from: {}",
            available.join(", ")
        ));
    }

    // 前台优先：Windows 用 `GetForegroundWindow`；macOS 的 `CGWindowList` 返回
    // 顺序即前台到后台，取枚举首项即可。
    #[cfg(windows)]
    let foreground =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } as isize;
    #[cfg(target_os = "macos")]
    let foreground = windows
        .first()
        .map(|window| window.hwnd)
        .unwrap_or_default();
    let chosen = matched
        .iter()
        .find(|window| window.hwnd == foreground)
        .copied()
        .unwrap_or(matched[0]);
    let description = if chosen.title.is_empty() {
        format!("hwnd={}", chosen.hwnd)
    } else {
        format!("'{}' (hwnd={})", chosen.title, chosen.hwnd)
    };
    Ok((chosen.hwnd, description))
}

/// 解析进程可执行文件完整路径（受保护/跨会话进程可能失败，返回 None）。
///
/// Windows：`QueryFullProcessImageNameW`；macOS：`proc_pidpath`（内核态直读，
/// 不触发 `OpenProcess` 式权限问题，但被沙盒约束的系统进程仍可能失败）。
#[cfg(windows)]
pub(crate) fn query_process_exe(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

    let mut buffer = vec![0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: 句柄由 OpenProcess 返回并在用后被关闭；缓冲区容量以 size 告知系统。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
    }
    buffer.truncate(size as usize);
    Some(String::from_utf16_lossy(&buffer))
}

/// macOS：`proc_pidpath` 解析进程可执行文件完整路径。
#[cfg(target_os = "macos")]
pub(crate) fn query_process_exe(pid: u32) -> Option<String> {
    crate::ax_api::process_path(pid)
}

#[cfg(test)]
#[path = "app_discovery_tests.rs"]
mod tests;
