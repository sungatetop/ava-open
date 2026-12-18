//! 桌面输入活动监视（对齐 dsh `DesktopActivity` 的 `AgentInputTag` 机制，ADR-014）。
//!
//! `GetLastInputInfo` 记录的是**桌面上的所有输入**，不区分来源，ava 自身经 enigo
//! 注入的点击/键入同样会推进它 —— 导致每次动作结束后空闲时长被自己清零，
//! input-gap 必然白等满 `quiet_ms`，边界上还会误报 `USER_ACTIVE`。
//!
//! 本模块用 Raw Input 替代：消息专用窗口（`HWND_MESSAGE`）+ `RIDEV_INPUTSINK`
//! 接收 `WM_INPUT`，按「真实设备 **或** `dwExtraInfo` 不是 [`AGENT_INPUT_TAG`]」
//! 判定为用户输入。自身注入的事件由 [`enigo_settings`] 统一打上该标记，因此被排除。
//!
//! 监视线程为进程级单例，随进程退出而结束（不做显式销毁）。
//!
//! macOS 无 Raw Input 等价物，改用 `CGEventSourceSecondsSinceLastEventType`
//! （HID 系统态）读输入空闲：后台输入 `CGEventPostToPid` 不进 HID 流，天然免
//! 自污染；系统路径 enigo 注入（`CGEventPost`）仍会清零 idle——Phase 1 已知
//! 差异，系统路径 input-gap 会白等满 quiet_ms（ADR-008 M5）。

// 原子量仅供 Windows Raw Input 监视线程使用；macOS 走 ax_api 空闲探测。
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// ava 自身注入事件的标记值（与 dsh `AgentInputTag` 同值，便于跨实现比对）。
pub(crate) const AGENT_INPUT_TAG: usize = 0x4453_4843;

/// 构造带 agent 标记的 enigo 设置。
///
/// **所有**注入路径必须经此构造：enigo 用 `windows_dw_extra_info` 给每个事件打
/// `dwExtraInfo`，Raw Input 侧据此把自身注入从「用户输入」中排除。业务代码直接
/// `Settings::default()` 会让该路径的注入被误判为用户操作（ADR-014 D1）。
pub(crate) fn enigo_settings() -> enigo::Settings {
    enigo::Settings {
        windows_dw_extra_info: Some(AGENT_INPUT_TAG),
        ..enigo::Settings::default()
    }
}

/// 距上一次**用户**输入（已排除 agent 注入）的毫秒数；探测不可用时为 `None`。
#[cfg(windows)]
pub(crate) fn idle_ms() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;

    if !ensure_monitor() {
        return None;
    }
    let last = LAST_INPUT.load(Ordering::Acquire);
    if last == 0 {
        return None;
    }
    // SAFETY: 无参数、无副作用的只读取值。
    let now = unsafe { GetTickCount64() };
    Some(now.saturating_sub(last))
}

/// macOS：`CGEventSourceSecondsSinceLastEventType`（HID 系统态，
/// `kCGAnyInputEventType` 一次查询覆盖全部键鼠事件）。后台路径
/// `CGEventPostToPid` 不进 HID 流，天然免自污染；系统路径 enigo 注入
/// （`CGEventPost`）仍会清零——Phase 1 已知差异（ADR-008 M5）。
#[cfg(target_os = "macos")]
pub(crate) fn idle_ms() -> Option<u64> {
    let seconds = crate::ax_api::idle_seconds_since_last_input()?;
    // f64 → u64 为饱和转换；NaN/负值已在 ax_api 侧归一为 None。
    Some((seconds * 1000.0) as u64)
}

/// 其他平台无 Raw Input / HID 空闲探测等价能力 → 恒 `None`（fail-open）。
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn idle_ms() -> Option<u64> {
    None
}

/// 输入归属判定：来自真实设备，或 extra 不等于 agent 标记时，才算用户输入。
///
/// `SendInput` 注入的事件 `hDevice` 为空；带 [`AGENT_INPUT_TAG`] 的空设备事件即
/// ava 自身注入，必须排除（ADR-014 D3）。
#[cfg(windows)]
fn counts_as_user_input(real_device: bool, extra: u32) -> bool {
    real_device || extra != AGENT_INPUT_TAG as u32
}

/// 最近一次用户输入的 tick（`GetTickCount64` 基准）；`0` 表示尚未建立基线。
#[cfg(windows)]
static LAST_INPUT: AtomicU64 = AtomicU64::new(0);

/// 监视状态：`STARTING` → `READY` / `UNAVAILABLE`（失败后不可恢复）。
#[cfg(windows)]
const STARTING: u8 = 0;
#[cfg(windows)]
const READY: u8 = 1;
#[cfg(windows)]
const UNAVAILABLE: u8 = 2;

#[cfg(windows)]
static STATE: AtomicU8 = AtomicU8::new(STARTING);

/// 等待监视线程就绪的上限：注册通常 <10ms，2s 足够覆盖极端慢盘/杀软拦截。
#[cfg(windows)]
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// 就绪等待的轮询步长。
#[cfg(windows)]
const READY_POLL: std::time::Duration = std::time::Duration::from_millis(5);

/// 启动监视线程（单例）并等它就绪；返回监视是否可用。
///
/// 线程起不来时 `STATE` 永远停在 `STARTING`，等满 `READY_TIMEOUT` 后返回 `false`
/// → 上层 fail-open 放行。
#[cfg(windows)]
fn ensure_monitor() -> bool {
    use std::sync::Once;

    static START: Once = Once::new();
    START.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("ava-desktop-activity".into())
            .spawn(monitor_thread);
        if spawned.is_err() {
            STATE.store(UNAVAILABLE, Ordering::Release);
        }
    });
    let deadline = std::time::Instant::now() + READY_TIMEOUT;
    loop {
        match STATE.load(Ordering::Acquire) {
            READY => return true,
            UNAVAILABLE => return false,
            _ if std::time::Instant::now() >= deadline => return false,
            _ => std::thread::sleep(READY_POLL),
        }
    }
}

/// 监视线程主体：建消息专用窗口 → 注册 Raw Input → 消息泵。
#[cfg(windows)]
fn monitor_thread() {
    use windows_sys::Win32::UI::Input::{
        RegisterRawInputDevices, RAWINPUTDEVICE, RIDEV_INPUTSINK, RIDEV_REMOVE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW, MSG,
        HWND_MESSAGE, WNDCLASSW,
    };

    let class_name = to_wide("AvaDesktopActivityWindow");
    let window_name = to_wide("Ava Desktop Activity");
    let class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: std::ptr::null_mut(),
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    // SAFETY: `class` 的字符串字段指向在本次调用期间存活的 `Vec<u16>`。
    if unsafe { RegisterClassW(&class) } == 0 {
        STATE.store(UNAVAILABLE, Ordering::Release);
        return;
    }
    // SAFETY: 类名已注册；其余参数为空/零值，消息专用窗口不需要可见性尺寸。
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        STATE.store(UNAVAILABLE, Ordering::Release);
        return;
    }
    // 鼠标（UsagePage 1 / Usage 2）与键盘（Usage 6）都订阅；INPUTSINK 让窗口在
    // 无前台焦点时也能收到 WM_INPUT。
    let devices = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
    ];
    // SAFETY: 数组成员与长度一致，结构大小按 API 要求传入。
    let registered = unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        )
    };
    if registered == 0 {
        // SAFETY: hwnd 由本函数创建且尚未销毁。
        unsafe { DestroyWindow(hwnd) };
        STATE.store(UNAVAILABLE, Ordering::Release);
        return;
    }

    LAST_INPUT.store(baseline_tick(), Ordering::Release);
    STATE.store(READY, Ordering::Release);

    // 消息泵：WM_INPUT 在 `wnd_proc` 内处理。
    // SAFETY: MSG 是全 POD 结构，零初始化合法。
    let mut message: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: 标准 Win32 消息循环；`message` 由 API 填写。
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: `message` 由 GetMessageW 填写。
        unsafe { DispatchMessageW(&message) };
    }

    let remove = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: std::ptr::null_mut(),
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: std::ptr::null_mut(),
        },
    ];
    // SAFETY: 退出路径上的尽力清理，失败无副作用。
    unsafe {
        RegisterRawInputDevices(
            remove.as_ptr(),
            remove.len() as u32,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        );
        DestroyWindow(hwnd);
    }
}

/// 初始基线：用 `GetLastInputInfo` 取一次（此后不再读它）。
///
/// `dwTime` 是 32 位 tick，与 `GetTickCount64` 不同基准：先求 32 位差值再回推到
/// 64 位时间轴。取不到时以「当前时刻」为基线（空闲 0），退化为保守等待。
#[cfg(windows)]
fn baseline_tick() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` 是栈上有效结构，cbSize 已按 API 要求填写。
    let ok = unsafe { GetLastInputInfo(&mut info) };
    // SAFETY: 无参数、无副作用的只读取值。
    let now64 = unsafe { GetTickCount64() };
    if ok == 0 {
        return now64;
    }
    // SAFETY: 同上。
    let now32 = unsafe { GetTickCount() };
    now64.saturating_sub(u64::from(now32.wrapping_sub(info.dwTime)))
}

/// 窗口过程：只在 `WM_INPUT` 时读包，其余交给 `DefWindowProcW`。
#[cfg(windows)]
unsafe extern "system" fn wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_INPUT};

    if msg == WM_INPUT {
        // WM_INPUT 的 `HRAWINPUT` 在 `lparam`；`wparam` 是 `RIM_INPUT`/
        // `RIM_INPUTSINK` 标志（本窗口用 INPUTSINK 注册，通常为 1）。
        read_raw_input(lparam as windows_sys::Win32::UI::Input::HRAWINPUT);
    }
    // SAFETY: 标准默认处理。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 解析一条 `WM_INPUT`：按设备来源与 extra 判定是否计入用户输入。
#[cfg(windows)]
unsafe fn read_raw_input(hraw: windows_sys::Win32::UI::Input::HRAWINPUT) {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };

    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    // SAFETY: 先探长度，pdata 传空是 API 约定的用法。
    let probed = unsafe {
        GetRawInputData(hraw, RID_INPUT, std::ptr::null_mut(), &mut size, header_size)
    };
    if probed == u32::MAX || size == 0 {
        mark_unavailable();
        return;
    }
    // `RAWINPUT` 含指针/64 位字段，缓冲按 u64 对齐分配。
    let mut buffer = vec![0u64; size.div_ceil(8) as usize];
    let mut written_size = size;
    // SAFETY: 缓冲长度 ≥ 探测到的 size，指针按 u64 对齐。
    let written = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            buffer.as_mut_ptr().cast(),
            &mut written_size,
            header_size,
        )
    };
    if written == u32::MAX || written == 0 {
        mark_unavailable();
        return;
    }
    // SAFETY: 缓冲已由 API 填满，`RAWINPUT` 是 repr(C) 布局。
    let raw = unsafe { &*buffer.as_ptr().cast::<RAWINPUT>() };
    let extra = match raw.header.dwType {
        // SAFETY: `dwType` 与 union 成员一一对应。
        RIM_TYPEMOUSE => unsafe { raw.data.mouse.ulExtraInformation },
        // SAFETY: 同上。
        RIM_TYPEKEYBOARD => unsafe { raw.data.keyboard.ExtraInformation },
        // HID 等其余类型不参与键鼠空闲判定。
        _ => return,
    };
    if counts_as_user_input(!raw.header.hDevice.is_null(), extra) {
        // SAFETY: 无参数、无副作用的只读取值。
        LAST_INPUT.store(unsafe { GetTickCount64() }, Ordering::Release);
    }
}

/// 包无法解析时置不可用：宁可 fail-open 放行，也不给出可能错误的空闲值。
#[cfg(windows)]
fn mark_unavailable() {
    STATE.store(UNAVAILABLE, Ordering::Release);
}

/// UTF-16 空结尾宽字符串。
#[cfg(windows)]
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(all(test, windows))]
#[path = "desktop_activity_tests.rs"]
mod tests;
