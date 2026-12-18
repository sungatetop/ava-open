//! 后台输入路由（ADR-008 D1–D6、D12）：携带 `app_id`/`window_title` 的键鼠
//! action 定向投递到目标窗口，不占用系统输入队列、不抢焦点、不移动真实光标。
//!
//! 路由契约：
//! - 选择（D1）：键鼠 action 且带目标窗口 → 后台；缺省 → 系统路径（保留
//!   `system_input_enabled` 门控与全局 input-gap 等待，行为不变）；
//! - 坐标（D2）：物理像素，原点 = 目标窗口矩形左上角（含标题栏），换算时减去
//!   客户区在窗口内的偏移；截图即坐标基准，2x/1x 口径一致；
//! - 预检（D4/D12）：UWP（applicationframehost 宿主）→ `BACKGROUND_INPUT_
//!   UNSUPPORTED` 不降级；最小化 → `TARGET_WINDOW_MINIMIZED` 绝不自动还原；
//!   DPI 虚拟化目标 → 可诊断错误而非静默偏移；
//! - 让路（D5）：目标窗口是前台且用户活跃 → 等待，超时 `USER_ACTIVE`；目标不
//!   在前台立即派发（替代全局 input-gap 的窗口级判定）；
//! - 授权（D6）：后台输入同样受每应用授权约束，deny 短路；
//! - 派发 ≠ 生效（D4）：PostMessage 只保证送达，模型需截图/UiSnapshot 自验。

use serde_json::Value;

#[cfg(windows)]
use crate::background_protocol as protocol;
use crate::input_gap::IdleProbe;

/// 后台路由可用的动作集合（键鼠注入类；`cursor_position` 只读不属于）。
///
/// 必须与 `computer_tool::SYSTEM_INPUT_ACTIONS` 保持一致（由单测互锁）。
pub(crate) fn backgroundable(action: &str) -> bool {
    matches!(
        action,
        "key"
            | "type"
            | "mouse_move"
            | "left_click"
            | "left_click_drag"
            | "right_click"
            | "middle_click"
            | "double_click"
            | "scroll"
    )
}

/// UWP 宿主进程名（D4：应用内容在独立 core window，PostMessage 不可达）。
#[cfg_attr(not(windows), allow(dead_code))]
const UWP_HOST_EXE: &str = "applicationframehost.exe";

/// 预检输入快照（纯数据；Win32 采集与判定解耦，判定可跨平台单测）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct TargetFacts {
    /// 目标进程 exe 文件名（小写）；查询失败为 `None`（fail-open 不误伤）。
    pub process_name: Option<String>,
    /// 目标窗口是否最小化。
    pub minimized: bool,
    /// DPI 预检失败原因（None 表示坐标可直接按物理像素投递）。
    pub dpi_error: Option<String>,
}

/// 预检判定（ADR-008 D4/D12）：UWP → 不降级拒绝；最小化 → 结构化错误（绝不
/// 自动还原）；DPI 虚拟化 → 可诊断错误。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn precheck(facts: &TargetFacts) -> Result<(), String> {
    if let Some(name) = &facts.process_name {
        if name == UWP_HOST_EXE {
            return Err(format!(
                "BACKGROUND_INPUT_UNSUPPORTED: '{name}' hosts UWP app content in a separate \
                 core window that cannot receive posted messages. Use the UiSnapshot/UiAction \
                 accessibility path for this app instead (window targeting still works for \
                 screenshots)."
            ));
        }
    }
    if facts.minimized {
        return Err(
            "TARGET_WINDOW_MINIMIZED: the target window is minimized, so background input \
             cannot reach it. Background input never restores windows automatically; ask the \
             user to restore the window or pick a different target."
                .to_string(),
        );
    }
    if let Some(reason) = &facts.dpi_error {
        return Err(format!(
            "BACKGROUND_INPUT_UNSUPPORTED_DPI: {reason}. Background coordinates cannot be \
             translated reliably; use the UiSnapshot/UiAction accessibility path for this \
             app instead."
        ));
    }
    Ok(())
}

/// 窗口级让路时间参数（缺省对齐 input-gap：800ms 静默 / 3s 上限 / 100ms 轮询）。
#[derive(Clone, Copy)]
pub(crate) struct YieldTimings {
    pub quiet_ms: u64,
    pub max_wait_ms: u64,
    pub poll_ms: u64,
}

impl YieldTimings {
    /// 生产缺省参数。
    pub(crate) const fn production() -> Self {
        Self {
            quiet_ms: 800,
            max_wait_ms: 3000,
            poll_ms: 100,
        }
    }
}

/// 让路单步判定（D5，纯逻辑）：目标不在前台 → 放行；前台 + 已静默 → 放行；
/// 前台 + 活跃 → 等待（返回 false）；探测失败 → fail-open 放行。
pub(crate) fn yield_step(
    target_is_foreground: bool,
    idle_ms: Option<u64>,
    quiet_ms: u64,
) -> bool {
    if !target_is_foreground {
        return true;
    }
    match idle_ms {
        None => true,
        Some(idle) => idle >= quiet_ms,
    }
}

/// 窗口级让路等待（D5）：目标窗口（或同进程顶层窗口）持续前台且用户活跃时
/// 挂起派发；每轮重新检查前台（用户可能随时切走）；超时返回 `USER_ACTIVE`。
pub(crate) async fn wait_target_quiet(
    target_is_foreground: impl Fn() -> bool + Send,
    probe: IdleProbe,
    timings: YieldTimings,
) -> Result<(), String> {
    let started = std::time::Instant::now();
    loop {
        if yield_step(target_is_foreground(), probe(), timings.quiet_ms) {
            return Ok(());
        }
        if started.elapsed() >= std::time::Duration::from_millis(timings.max_wait_ms) {
            return Err(format!(
                "USER_ACTIVE: the user has been interacting with the target window within \
                 the last {}ms, so background input was deferred to avoid fighting the user. \
                 Retry this action shortly (after the user pauses), or ask the user to \
                 confirm before continuing.",
                timings.max_wait_ms
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(timings.poll_ms)).await;
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) async fn dispatch(
    _action: &str,
    _arguments: &Value,
    _consent_gate: Option<&crate::app_identity::AppConsentGate>,
    _idle_probe: Option<IdleProbe>,
) -> Result<Value, String> {
    Err(
        "BACKGROUND_INPUT_UNSUPPORTED: background window-targeted input is only implemented \
         on Windows and macOS; omit app_id/window_title to use the system input path."
            .to_string(),
    )
}

#[cfg(windows)]
pub(crate) async fn dispatch(
    action: &str,
    arguments: &Value,
    consent_gate: Option<&crate::app_identity::AppConsentGate>,
    idle_probe: Option<IdleProbe>,
) -> Result<Value, String> {
    let window_title = arguments.get("window_title").and_then(Value::as_str);
    let app_id = arguments.get("app_id").and_then(Value::as_str);

    // 1. 窗口定位（复用截图的定位语义：app_id 优先 → 标题子串 → 前台窗口兜底）。
    // 全程以 isize 持有 hwnd：裸指针跨 await 会破坏 future 的 Send 契约，
    // Win32 调用点就地转型。
    let (hwnd, description) =
        crate::app_discovery::resolve_window_handle(window_title, app_id)?;

    // 2-4. 授权 / 预检 / 几何采集：裸指针 hwnd_ptr 只在这个作用域内存活
    //（await 之前），跨 await 只保留 Send 安全的 isize 与数值元组。
    use windows_sys::Win32::Foundation::{POINT, RECT};
    let (pid, offset, client_size, client_origin_screen) = {
        let hwnd_ptr = hwnd as windows_sys::Win32::Foundation::HWND;
        let pid = {
            let mut pid = 0u32;
            // SAFETY: hwnd 来自窗口枚举，指针出参为合法可写内存。
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                    hwnd_ptr,
                    &mut pid,
                );
            }
            pid
        };
        if let Some(gate) = consent_gate {
            let app_key = crate::app_discovery::app_key_of_pid(pid);
            if gate(&app_key) == crate::app_identity::AppConsent::Deny {
                return Err(crate::app_identity::denied_message(&app_key));
            }
        }

        // 3. 预检（UWP / 最小化 / DPI）。
        let minimized =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hwnd_ptr) != 0 };
        let process_name = crate::app_discovery::query_process_exe(pid)
            .map(|exe| {
                std::path::Path::new(&exe)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or(exe)
            });
        let dpi_error = dpi_preflight_error(hwnd_ptr);
        precheck(&TargetFacts {
            process_name,
            minimized,
            dpi_error,
        })?;

        // 4. 几何采集（PMv2 线程上下文下读取物理像素，D2）。
        // guard 只需覆盖几何查询（PostMessage 坐标按目标窗口 awareness 虚拟化，
        // 与调用线程上下文无关），作用域内释放以满足 future Send。
        let (offset, client_size, client_origin_screen) = {
            let _dpi_guard = crate::window_capture::DpiAwarenessGuard::per_monitor_v2();
            let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: hwnd 合法，RECT 出参可写；失败即窗口态异常，结构化报错。
            unsafe {
                if windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd_ptr, &mut rect)
                    == 0
                {
                    return Err(format!(
                        "Failed to read target window geometry for '{description}'."
                    ));
                }
            }
            let mut origin = POINT { x: 0, y: 0 };
            // SAFETY: hwnd 合法，POINT 出参可写。
            unsafe {
                // ClientToScreen 位于 Graphics::Gdi（历史划分，与 Gdi 无关）。
                if windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd_ptr, &mut origin) == 0 {
                    return Err(format!(
                        "Failed to read target window client origin for '{description}'."
                    ));
                }
            }
            let mut client_rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: hwnd 合法，RECT 出参可写。
            unsafe {
                if windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(
                    hwnd_ptr,
                    &mut client_rect,
                ) == 0
                {
                    return Err(format!(
                        "Failed to read target window client area for '{description}'."
                    ));
                }
            }
            (
                (origin.x - rect.left, origin.y - rect.top),
                (client_rect.right - client_rect.left, client_rect.bottom - client_rect.top),
                (origin.x, origin.y),
            )
        };
        (pid, offset, client_size, client_origin_screen)
    };

    // 5. 窗口级让路（D5）：目标（或同进程顶层窗口）前台且用户活跃时等待。
    // 闭包需满足 Send（跨 await），HWND 以 isize 捕获。
    if let Some(probe) = idle_probe {
        let target_hwnd = hwnd;
        let target_pid = pid;
        wait_target_quiet(
            move || {
                let foreground =
                    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                if foreground as isize == target_hwnd {
                    return true;
                }
                let mut foreground_pid = 0u32;
                // SAFETY: hwnd 合法，pid 出参可写。
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        foreground,
                        &mut foreground_pid,
                    );
                }
                foreground_pid == target_pid
            },
            probe,
            YieldTimings::production(),
        )
        .await?;
    }

    // 6. 动作展开并投递（键盘消息统一投目标线程的焦点窗口，D3）。
    // await 结束后重新转型，此段不再有跨 await 的裸指针。
    let hwnd_ptr = hwnd as windows_sys::Win32::Foundation::HWND;
    let (messages, modifier_vks, note) = match action {
        "key" => {
            let (messages, modifier_vks) = build_key_messages(arguments)?;
            let note = (!modifier_vks.is_empty()).then_some(MODIFIER_NOTE);
            (messages, modifier_vks, note)
        }
        "type" => (build_text_messages(arguments)?, Vec::new(), None),
        "mouse_move"
        | "left_click"
        | "left_click_drag"
        | "right_click"
        | "middle_click"
        | "double_click"
        | "scroll" => {
            let (messages, note) =
                build_mouse_messages(action, arguments, offset, client_origin_screen, client_size)?;
            (messages, Vec::new(), note)
        }
        other => return Err(format!("Unsupported background action: {other}")),
    };
    let target_window = if matches!(action, "key" | "type") {
        keyboard_target(hwnd_ptr)
    } else {
        hwnd_ptr
    };
    // 带修饰键的组合键需要目标线程看到修饰键按下态（PostMessage 不更新键态表），
    // 走同步投递 + 临时键态；纯字符/裸键保持异步 PostMessage。
    let dispatched = if modifier_vks.is_empty() {
        post_all(target_window, &messages)?
    } else {
        send_with_modifier_state(target_window, &messages, &modifier_vks)?;
        messages.len()
    };
    Ok(serde_json::json!({
        "ok": true,
        "data": {
            "message": format!(
                "Dispatched '{action}' to {description} in the background \
                 ({dispatched} messages delivered). Background input does not steal focus or \
                 move the system cursor; dispatched does not mean applied, so take a \
                 screenshot of this window to verify the effect before continuing."
            ),
            "target": description,
            "action": action,
            "dispatched_messages": dispatched,
            "note": note,
        },
    }))
}

/// 键盘投递目标（D3）：目标线程的焦点窗口；无焦点时回退目标顶层窗口。
#[cfg(windows)]
fn keyboard_target(hwnd: windows_sys::Win32::Foundation::HWND) -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
    // SAFETY: hwnd 合法，GUITHREADINFO 先置 cbSize 再传入。
    unsafe {
        let thread_id =
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd,
                std::ptr::null_mut(),
            );
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(thread_id, &mut info) != 0 && !info.hwndFocus.is_null() {
            info.hwndFocus
        } else {
            hwnd
        }
    }
}

/// `key` action → 组合键消息序列（复用系统路径的解析与系统快捷键拒绝）。
///
/// 返回值第二项是参与组合的修饰键虚拟键：非空时派发层需要模拟修饰键按下态
///（`PostMessage` 不更新目标线程的键态表，`GetKeyState` 读不到）。
#[cfg(windows)]
fn build_key_messages(arguments: &Value) -> Result<(Vec<protocol::PostedMessage>, Vec<u8>), String> {
    let key_str = arguments
        .get("key")
        .and_then(Value::as_str)
        .ok_or("key is required for the 'key' action")?;
    let (modifier_keys, main_key) =
        crate::computer_tool::ComputerTool::parse_chord(key_str, arguments.get("modifiers"))?;

    let modifier_vks: Vec<u8> = modifier_keys
        .iter()
        .map(|key| {
            protocol::vk_of_key(*key)
                .ok_or_else(|| format!("Modifier {key:?} is not supported for background input"))
        })
        .collect::<Result<_, _>>()?;
    let main_vk = match protocol::vk_of_key(main_key) {
        Some(vk) => vk,
        None => match main_key {
            enigo::Key::Unicode(ch) => vk_keyscan(ch)
                .ok_or_else(|| format!("Key '{ch}' has no virtual key on the active layout"))?,
            other => {
                return Err(format!("Key {other:?} is not supported for background input"));
            }
        },
    };
    let main_char = protocol::char_payload(main_key, &modifier_keys);
    let messages = protocol::key_sequence(
        &modifier_vks,
        main_vk,
        protocol::scancode_of_vk(main_vk),
        main_char,
    );
    Ok((messages, modifier_vks))
}

/// `type` action → 逐字符消息序列（键盘消息统一投目标线程焦点窗口）。
#[cfg(windows)]
fn build_text_messages(arguments: &Value) -> Result<Vec<protocol::PostedMessage>, String> {
    let text = arguments
        .get("text")
        .and_then(Value::as_str)
        .ok_or("text is required for the 'type' action")?;
    // 文本不带坐标；焦点目标在投递阶段解析（build 阶段保持纯序列）。
    let messages = protocol::text_sequence(text);
    Ok(messages)
}

/// 鼠标 action → 消息序列：窗口物理坐标 → 客户区坐标（D2），校验落在客户区内。
///
/// 仅 Windows 投递路径使用（macOS 鼠标走 `build_mouse_specs` 的 AX 事件序列）。
#[cfg(windows)]
fn build_mouse_messages(
    action: &str,
    arguments: &Value,
    offset: (i32, i32),
    client_origin_screen: (i32, i32),
    client_size: (i32, i32),
) -> Result<(Vec<protocol::PostedMessage>, Option<&'static str>), String> {
    let point = parse_coordinate(arguments)?;
    let client = client_point(point, offset, client_size)?;
    // 滚轮 lParam 用客户点对应的屏幕坐标（对齐真实输入语义）。
    let screen = (
        client_origin_screen.0 + client.0,
        client_origin_screen.1 + client.1,
    );
    let messages = match action {
        "mouse_move" => protocol::move_sequence(client),
        "left_click" => protocol::click_sequence(protocol::MouseButton::Left, client),
        "double_click" => protocol::double_click_sequence(client),
        "right_click" => protocol::click_sequence(protocol::MouseButton::Right, client),
        "middle_click" => protocol::click_sequence(protocol::MouseButton::Middle, client),
        "left_click_drag" => protocol::drag_sequence(client),
        "scroll" => {
            let direction = arguments
                .get("direction")
                .and_then(Value::as_str)
                .ok_or("direction is required for the 'scroll' action")?;
            let amount = arguments.get("amount").and_then(Value::as_i64).unwrap_or(3);
            let amount = i32::try_from(amount)
                .map_err(|_| format!("scroll amount out of range: {amount}"))?;
            protocol::wheel_sequence(direction, amount, screen)?
        }
        other => return Err(format!("Unsupported background mouse action: {other}")),
    };
    let note = (action == "left_click_drag").then_some(
        "Background drag presses, moves and releases at the destination point only (there is \
         no independent start point); for real drags split the gesture into two clicks or use \
         the system input path.",
    );
    Ok((messages, note))
}

/// 解析 `coordinate`（窗口相对物理像素 `[x, y]`）。
fn parse_coordinate(arguments: &Value) -> Result<(i32, i32), String> {
    let coordinate = arguments
        .get("coordinate")
        .and_then(Value::as_array)
        .ok_or(
            "coordinate is required for mouse actions in background mode (window-relative \
             physical pixels from the window screenshot)",
        )?;
    if coordinate.len() != 2 {
        return Err(format!("coordinate must be [x, y], got {coordinate:?}"));
    }
    let x = coordinate[0]
        .as_i64()
        .ok_or("coordinate[0] must be an integer")?;
    let y = coordinate[1]
        .as_i64()
        .ok_or("coordinate[1] must be an integer")?;
    let x = i32::try_from(x).map_err(|_| format!("coordinate x out of range: {x}"))?;
    let y = i32::try_from(y).map_err(|_| format!("coordinate y out of range: {y}"))?;
    Ok((x, y))
}

/// 窗口物理坐标 → 客户区坐标并校验在界内（D2；纯逻辑便于跨平台单测）。
///
/// `offset` 为客户区原点在窗口矩形内的偏移（含标题栏），坐标不做任何缩放
/// （截图即坐标基准，2x/1x 物理口径一致）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn client_point(
    point: (i32, i32),
    offset: (i32, i32),
    client_size: (i32, i32),
) -> Result<(i32, i32), String> {
    let client = (point.0 - offset.0, point.1 - offset.1);
    if client.0 < 0 || client.0 >= client_size.0 || client.1 < 0 || client.1 >= client_size.1 {
        return Err(format!(
            "Coordinate ({}, {}) is outside the target window's client area \
             (window-relative physical pixels, client area {}x{}). Background clicks only \
             reach the client area; for title bar or menu interactions use UiAction or the \
             system input path.",
            point.0, point.1, client_size.0, client_size.1
        ));
    }
    Ok(client)
}

#[cfg(target_os = "macos")]
pub(crate) async fn dispatch(
    action: &str,
    arguments: &Value,
    consent_gate: Option<&crate::app_identity::AppConsentGate>,
    idle_probe: Option<IdleProbe>,
) -> Result<Value, String> {
    use crate::ax_api;

    let window_title = arguments.get("window_title").and_then(Value::as_str);
    let app_id = arguments.get("app_id").and_then(Value::as_str);

    // 1. 窗口定位（复用截图定位语义：app_id 优先 → 标题子串 → 前台窗口兜底）。
    // macOS 的窗口句柄即 CGWindowID（isize 持有，跨 await 保持 Send）。
    let (window, description) =
        crate::app_discovery::resolve_window_handle(window_title, app_id)?;
    let window_id = u32::try_from(window)
        .map_err(|_| format!("Invalid macOS window id {window} for '{description}'"))?;

    // 2. 窗口态预检：窗口须仍在且在屏（最小化等价处理，绝不自动还原）。
    let info = ax_api::copy_window_infos()?
        .into_iter()
        .find(|info| info.window_id == window_id)
        .ok_or_else(|| {
            format!(
                "TARGET_WINDOW_CLOSED: the target window '{description}' no longer exists. \
                 Re-run ListApps/UiSnapshot to pick a live window target."
            )
        })?;
    if !info.on_screen {
        return Err(
            "TARGET_WINDOW_MINIMIZED: the target window is minimized or off-screen, so \
             background input cannot reach it. Background input never restores windows \
             automatically; ask the user to restore the window or pick a different target."
                .to_string(),
        );
    }
    let pid = info.pid;

    // 3. 每应用授权（D6）：deny 短路。
    if let Some(gate) = consent_gate {
        let app_key = crate::app_discovery::app_key_of_pid(pid);
        if gate(&app_key) == crate::app_identity::AppConsent::Deny {
            return Err(crate::app_identity::denied_message(&app_key));
        }
    }

    // 4. 窗口级让路（D5）：目标进程的前台窗口在用户活跃时等待，超时 USER_ACTIVE。
    if let Some(probe) = idle_probe {
        wait_target_quiet(
            move || foreground_pid_matches(pid),
            probe,
            YieldTimings::production(),
        )
        .await?;
    }

    // 5. 动作展开并定向投递（CGEventPostToPid 不进 HID 流，不污染 idle 探测）。
    let (specs, note) = match action {
        "key" => (build_key_specs(arguments)?, None),
        "type" => (build_text_specs(arguments)?, None),
        "mouse_move"
        | "left_click"
        | "left_click_drag"
        | "right_click"
        | "middle_click"
        | "double_click"
        | "scroll" => build_mouse_specs(action, arguments, &info)?,
        other => return Err(format!("Unsupported background action: {other}")),
    };
    let gap_ms = if action == "type" {
        crate::ax_events::TEXT_GAP_MS
    } else {
        crate::ax_events::EVENT_GAP_MS
    };
    let dispatched = specs.len();
    // 逐事件 sleep 的投递循环放专用线程，避免阻塞 tokio worker（10s 超时兜底）。
    crate::blocking::run_blocking(move || {
        crate::ax_events::post_specs(pid as i32, &specs, gap_ms)
    })
    .await?;
    Ok(serde_json::json!({
        "ok": true,
        "data": {
            "message": format!(
                "Dispatched '{action}' to {description} in the background \
                 ({dispatched} events posted). Background input does not steal focus or \
                 move the system cursor; dispatched does not mean applied, so take a \
                 screenshot of this window to verify the effect before continuing."
            ),
            "target": description,
            "action": action,
            "dispatched_messages": dispatched,
            "note": note,
        },
    }))
}

/// 目标进程是否持有前台窗口（D5 让路判定）。
///
/// `CGWindowListCopyWindowInfo` 返回顺序即 z 序（最前在前），首个普通层
/// （layer==0）在屏窗口即前台窗口；枚举失败 → false → 放行（fail-open，
/// 对齐 Windows `GetForegroundWindow` 失败语义）。
#[cfg(target_os = "macos")]
fn foreground_pid_matches(target_pid: u32) -> bool {
    let Ok(infos) = crate::ax_api::copy_window_infos() else {
        return false;
    };
    infos
        .iter()
        .find(|info| info.layer == 0 && info.on_screen)
        .is_some_and(|info| info.pid == target_pid)
}

/// 窗口相对物理像素（截图基准）→ 全局逻辑点（CGEvent 坐标口径）。
///
/// Retina 标定：scale = 截图物理尺寸 ÷ `kCGWindowBounds` 逻辑尺寸，逐轴换算
/// （bounds.origin 为全局逻辑坐标，top-left 原点、y 向下，与 CGEvent 一致）。
#[cfg(target_os = "macos")]
fn window_point_to_global(
    point: (i32, i32),
    info: &crate::ax_api::CgWindowInfo,
    image_size: (usize, usize),
) -> Result<(f64, f64), String> {
    let (width, height) = (info.bounds[2], info.bounds[3]);
    if width <= 0 || height <= 0 || image_size.0 == 0 || image_size.1 == 0 {
        return Err(format!(
            "Cannot calibrate background coordinates: window geometry {width}x{height}, \
             capture {}x{}.",
            image_size.0, image_size.1
        ));
    }
    let scale_x = image_size.0 as f64 / f64::from(width);
    let scale_y = image_size.1 as f64 / f64::from(height);
    Ok((
        f64::from(info.bounds[0]) + f64::from(point.0) / scale_x,
        f64::from(info.bounds[1]) + f64::from(point.1) / scale_y,
    ))
}

/// `key` action → CGEvent 组合键序列（复用系统路径解析与系统快捷键拒绝）。
#[cfg(target_os = "macos")]
fn build_key_specs(arguments: &Value) -> Result<Vec<crate::ax_events::EventSpec>, String> {
    use crate::ax_events as events;

    let key_str = arguments
        .get("key")
        .and_then(Value::as_str)
        .ok_or("key is required for the 'key' action")?;
    let (modifier_keys, main_key) =
        crate::computer_tool::ComputerTool::parse_chord(key_str, arguments.get("modifiers"))?;

    let modifiers: Vec<events::KeySpec> = modifier_keys
        .iter()
        .map(|key| {
            events::named_key(*key)
                .ok_or_else(|| format!("Modifier {key:?} is not supported for background input"))
        })
        .collect::<Result<_, _>>()?;
    // 字符键优先：US 布局定位物理键位（上档字符补 Shift 修饰），字符载荷经
    // Unicode 注入保证产出字符与布局解析一致；非字符键再按具名键位表注入。
    if let enigo::Key::Unicode(ch) = main_key {
        if let Some((keycode, flag)) = events::char_key(ch) {
            let mut modifiers = modifiers;
            if flag == events::FLAG_SHIFT && !modifier_keys.contains(&enigo::Key::Shift) {
                modifiers.push(events::KeySpec { keycode: 56, flag: events::FLAG_SHIFT });
            }
            return Ok(events::key_sequence(&modifiers, keycode, 0, Some(events::char_utf16(ch))));
        }
        return Err(format!(
            "Key '{ch}' has no physical key on the US layout; use the 'type' \
             action for text input or UiAction (set_value) for editable elements"
        ));
    }
    match events::named_key(main_key) {
        Some(spec) => Ok(events::key_sequence(&modifiers, spec.keycode, spec.flag, None)),
        other => Err(format!(
            "Key {other:?} is not supported for background input on macOS"
        )),
    }
}

/// `type` action → 逐字符 Unicode 注入序列（`CGEventPostToPid` 按 pid 定向，
/// 目标进程内焦点元素接收，无需解析焦点窗口）。
#[cfg(target_os = "macos")]
fn build_text_specs(arguments: &Value) -> Result<Vec<crate::ax_events::EventSpec>, String> {
    let text = arguments
        .get("text")
        .and_then(Value::as_str)
        .ok_or("text is required for the 'type' action")?;
    Ok(crate::ax_events::text_sequence(text))
}

/// 鼠标 action → CGEvent 序列：截图物理像素 → Retina 标定 → 全局逻辑点。
#[cfg(target_os = "macos")]
fn build_mouse_specs(
    action: &str,
    arguments: &Value,
    info: &crate::ax_api::CgWindowInfo,
) -> Result<(Vec<crate::ax_events::EventSpec>, Option<&'static str>), String> {
    use crate::ax_events as events;

    let point = parse_coordinate(arguments)?;
    let image_size = crate::ax_api::capture_window_dimensions(info.window_id)?;
    let global = window_point_to_global(point, info, image_size)?;
    let point = [global.0, global.1];
    let specs = match action {
        "mouse_move" => events::move_sequence(point),
        "left_click" => events::click_sequence(events::MouseButton::Left, 1, point),
        "double_click" => events::double_click_sequence(point),
        "right_click" => events::click_sequence(events::MouseButton::Right, 1, point),
        "middle_click" => events::click_sequence(events::MouseButton::Middle, 1, point),
        "left_click_drag" => events::drag_sequence(point),
        "scroll" => {
            let direction = arguments
                .get("direction")
                .and_then(Value::as_str)
                .ok_or("direction is required for the 'scroll' action")?;
            let amount = arguments.get("amount").and_then(Value::as_i64).unwrap_or(3);
            let amount = i32::try_from(amount)
                .map_err(|_| format!("scroll amount out of range: {amount}"))?;
            events::wheel_sequence(direction, amount, point)?
        }
        other => return Err(format!("Unsupported background mouse action: {other}")),
    };
    let note = (action == "left_click_drag").then_some(
        "Background drag presses, moves and releases at the destination point only (there is \
         no independent start point); for real drags split the gesture into two clicks or use \
         the system input path.",
    );
    Ok((specs, note))
}

/// 顺序投递；任何一条失败立即结构化报错（已投递条数写进错误，模型可判断半途态）。
#[cfg(windows)]
fn post_all(
    hwnd: windows_sys::Win32::Foundation::HWND,
    messages: &[protocol::PostedMessage],
) -> Result<usize, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

    for (index, message) in messages.iter().enumerate() {
        // SAFETY: hwnd 合法，消息参数为静态展开的常量载荷。
        let sent = unsafe {
            PostMessageW(hwnd, message.message, message.wparam, message.lparam)
        };
        if sent == 0 {
            // SAFETY: GetLastError 仅在失败分支读取，无中间调用。
            let error = unsafe { GetLastError() };
            return Err(format!(
                "PostMessage failed (error {error}) after dispatching {index} of {} messages",
                messages.len()
            ));
        }
    }
    Ok(messages.len())
}

/// `GetKeyboardState` / `SetKeyboardState`（`winuser.h`）：windows-sys 0.59 未导出
/// 这两个符号，按原形就地声明——键态表按虚拟键索引，固定 256 字节。
#[cfg(windows)]
mod keyboard_state {
    #[link(name = "user32")]
    extern "system" {
        /// 读取当前线程输入队列的键态表（失败返回 0）。
        pub fn GetKeyboardState(keystate: *mut u8) -> i32;
        /// 覆盖当前线程输入队列的键态表（失败返回 0）。
        pub fn SetKeyboardState(keystate: *const u8) -> i32;
    }
}

/// 后台组合键的固有限制说明（随 `key` 结果下发）：修饰键按下态经线程输入队列
/// 共享模拟，只对用 `GetKeyState` 判断修饰键的 Win32 控件有效；浏览器等按事件
/// 标志判断修饰键的进程收不到按下态。
#[cfg_attr(not(windows), allow(dead_code))]
const MODIFIER_NOTE: &str = "Held modifier keys are simulated through the shared thread input \
    queue, so they only reach targets that read modifier state via GetKeyState (classic Win32 \
    controls). Apps that infer modifiers from the input event itself (browsers, Electron, UWP) \
    will treat the main key as unmodified. Verify the result with a screenshot, and use the \
    system input path (omit app_id/window_title) when the chord has no effect.";

/// 带修饰键的组合键投递：先把当前线程挂到目标线程的输入队列（两线程共享键态
/// 表），置修饰键为按下，再逐条同步投递——目标处理每条消息时 `GetKeyState`
/// 都能读到修饰键按下态。
///
/// 不能沿用 `PostMessage`：投递的 `WM_KEYDOWN` 只进消息队列、不更新键态表，
/// 目标里的 `Ctrl+A` 会被当成裸键。异步投递也无法保证「处理时键态仍有效」，
/// 故这里用 `SendMessageTimeoutW`（`SMTO_ABORTIFHUNG` + 2s 上限），超时即
/// 结构化报错而不是无限等待。无论结果如何都还原原键态并解除挂接。
#[cfg(windows)]
fn send_with_modifier_state(
    hwnd: windows_sys::Win32::Foundation::HWND,
    messages: &[protocol::PostedMessage],
    modifier_vks: &[u8],
) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
    };

    use keyboard_state::{GetKeyboardState, SetKeyboardState};

    // SAFETY: hwnd 合法，pid 出参传 null 表示不关心。
    let target_thread = unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) };
    // SAFETY: GetCurrentThreadId 为纯查询。
    let current_thread = unsafe { GetCurrentThreadId() };
    if target_thread == 0 || target_thread == current_thread {
        return Err(
            "BACKGROUND_INPUT_UNSUPPORTED: cannot resolve the target input queue needed to \
             simulate held modifier keys, so modifier chords (e.g. Ctrl+A) cannot be delivered. \
             Use the system input path (omit app_id/window_title) for this key chord."
                .to_string(),
        );
    }
    // SAFETY: 两个线程 id 有效；挂接后键态表由两线程共享。
    if unsafe { AttachThreadInput(current_thread, target_thread, 1) } == 0 {
        return Err(
            "BACKGROUND_INPUT_UNSUPPORTED: failed to attach to the target thread input queue \
             (the target may be hung), so modifier chords (e.g. Ctrl+A) cannot be delivered. \
             Use the system input path (omit app_id/window_title) for this key chord."
                .to_string(),
        );
    }

    // 挂接之后再读键态：此时读到的是共享表（目标线程）的当前状态，作为还原基线。
    let mut original = [0u8; 256];
    // SAFETY: 缓冲区固定 256 字节，符合 GetKeyboardState 契约。
    let read_ok = unsafe { GetKeyboardState(original.as_mut_ptr()) } != 0;
    let mut modified = original;
    for vk in modifier_vks {
        modified[*vk as usize] = 0x80;
    }
    // SAFETY: 同一 256 字节缓冲区，已按 VK 索引置位。
    let applied = read_ok && unsafe { SetKeyboardState(modified.as_ptr()) } != 0;

    let mut outcome = Ok(());
    if !applied {
        outcome = Err(
            "BACKGROUND_INPUT_UNSUPPORTED: failed to simulate the held modifier keys required \
             for this chord. Use the system input path (omit app_id/window_title) instead."
                .to_string(),
        );
    } else {
        for (index, message) in messages.iter().enumerate() {
            let mut result = 0usize;
            // SAFETY: hwnd 合法，消息参数为静态展开的常量载荷，出参可写。
            let sent = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    message.message,
                    message.wparam,
                    message.lparam,
                    SMTO_ABORTIFHUNG,
                    2000,
                    &mut result,
                )
            };
            if sent == 0 {
                outcome = Err(format!(
                    "SendMessage to the background target timed out or failed after \
                     dispatching {index} of {} messages",
                    messages.len()
                ));
                break;
            }
        }
    }

    // SAFETY: 无论投递结果如何都还原基线键态并解除挂接，避免污染真实输入状态。
    unsafe {
        SetKeyboardState(original.as_ptr());
        AttachThreadInput(current_thread, target_thread, 0);
    }
    outcome
}

/// 活动布局下的字符 → 虚拟键（`VkKeyScanW`）；无映射返回 `None`。
#[cfg(windows)]
fn vk_keyscan(ch: char) -> Option<u8> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;
    let mut buffer = [0u16; 2];
    // encode_utf16 立即写入并返回未使用余量；VkKeyScanW 只关心首个 BMP 单元。
    ch.encode_utf16(&mut buffer);
    let unit = buffer[0];
    // SAFETY: VkKeyScanW 为纯查询，无指针参数。
    let result = unsafe { VkKeyScanW(unit) };
    if (result as u16) == 0xFFFF {
        None
    } else {
        Some((result & 0xFF) as u8)
    }
}

/// DPI 预检（ADR-008 验收：非 per-monitor 目标 + 非 100% 缩放 → 可诊断错误，
/// 不做静默折算）。
///
/// - per-monitor（v2/v1）：posted 坐标即物理像素，直接放行；
/// - 非 per-monitor 且监视器有效 DPI == 96（100% 缩放）：无虚拟化，放行；
/// - 其余：返回原因，派发层转为 `BACKGROUND_INPUT_UNSUPPORTED_DPI`。
#[cfg(windows)]
fn dpi_preflight_error(hwnd: windows_sys::Win32::Foundation::HWND) -> Option<String> {
    use windows_sys::Win32::Foundation::S_OK;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::HiDpi::{
        GetAwarenessFromDpiAwarenessContext, GetDpiForMonitor, GetWindowDpiAwarenessContext,
        DPI_AWARENESS_PER_MONITOR_AWARE, MDT_EFFECTIVE_DPI,
    };

    // SAFETY: hwnd 合法；全部为查询型 API，出参可写。
    unsafe {
        // v2 上下文在此同样返回 PER_MONITOR_AWARE（V2 是行为差异，不是 awareness 值）。
        let awareness =
            GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));
        if awareness == DPI_AWARENESS_PER_MONITOR_AWARE {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut dpi = 0u32;
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi) != S_OK {
            return Some(
                "the target window's DPI awareness and monitor effective DPI could not be \
                 probed"
                    .to_string(),
            );
        }
        if dpi == 96 {
            return None;
        }
        Some(format!(
            "the target window is not per-monitor DPI aware and its monitor effective DPI is \
             {dpi} ({}% scaling): the system would rescale posted window coordinates \
             unpredictably",
            dpi * 100 / 96
        ))
    }
}

#[cfg(test)]
#[path = "background_input_tests.rs"]
mod tests;
