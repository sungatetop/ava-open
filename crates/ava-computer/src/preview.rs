//! 窗口实时预览捕获门面（ADR-015）：供业务层（ava-server）订阅窗口帧。
//!
//! 职责收敛：窗口定位（复用 `app_discovery` 枚举）→ 每帧捕获（复用
//! `window_capture` 的 PrintWindow 路径）→ 等比缩放 + JPEG 编码。业务层只
//! 感知字节与失败分类，不接触 Win32；帧数据仅存在于内存，不落盘（ADR-015
//! 基线决议：预览帧非证据留档，会话结束即丢弃）。

use std::io::Cursor;

use screenshots::image::{imageops, DynamicImage, ImageFormat, RgbaImage};

/// 预览帧长边上限（像素）：对齐前端 zoom 上限 720px，超出则等比缩小后编码，
/// 控制 WS 帧体积。
pub const PREVIEW_MAX_EDGE: u32 = 720;

/// 预览登记窗口快照：定位成功时一次性探得的身份与尺寸。
///
/// `width`/`height` 为物理像素（DPI 感知上下文下读取），供业务层做
/// 最小窗口尺寸过滤（ADR-015 D7）与前端宽高比锁定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewWindow {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    pub width: u32,
    pub height: u32,
}

/// 预览帧：JPEG 字节 + 视图/原始尺寸 + 捕获时刻的标题与所属进程。
///
/// `pid` 每帧回报：业务层与登记 pid 比对即可检测所有者变更（ADR-008 D11，
/// hwnd 复用场景），本层不做判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewFrame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub title: String,
    pub pid: u32,
}

/// 帧捕获失败分类（ADR-015 失败态矩阵）：`Closed` 为终态（窗口销毁，业务层
/// 应停止订阅）；`Minimized`/`Capture` 可恢复（窗口还原后帧自动续流，无需
/// 重建订阅）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameFailure {
    Closed,
    Minimized,
    Capture(String),
}

/// 长边等比缩放：超过 `max_edge` 时按长边收缩，否则原样返回（不放大）。
pub(crate) fn scaled_size(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width <= max_edge && height <= max_edge {
        return (width, height);
    }
    if width >= height {
        let scaled_height = ((height as f64) * (max_edge as f64) / (width as f64))
            .round()
            .max(1.0) as u32;
        (max_edge, scaled_height)
    } else {
        let scaled_width = ((width as f64) * (max_edge as f64) / (height as f64))
            .round()
            .max(1.0) as u32;
        (scaled_width, max_edge)
    }
}

/// RGBA 帧编码为 JPEG 字节（Windows/macOS 捕获路径共用）。
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(crate) fn encode_jpeg(image: RgbaImage) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut buffer), ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(buffer)
}

/// 按目标定位预览窗口：`app_id` 优先，其次 `window_title` 子串（与窗口级
/// 截图同一匹配语义，复用 [`crate::app_discovery`] 枚举）。
#[cfg(windows)]
pub fn resolve_window(
    window_title: Option<&str>,
    app_id: Option<&str>,
) -> Result<PreviewWindow, String> {
    let (hwnd, _) = crate::app_discovery::resolve_window_handle(window_title, app_id)?;
    let Some((pid, title)) = probe_window(hwnd) else {
        return Err("preview: target window is no longer capturable".to_string());
    };
    let _dpi = crate::window_capture::DpiAwarenessGuard::per_monitor_v2();
    let rect = window_rect(hwnd).ok_or("preview: failed to query window rect")?;
    let (width, height) = crate::window_capture::rect_size(rect.left, rect.top, rect.right, rect.bottom)
        .ok_or("preview: window has no drawable area")?;
    Ok(PreviewWindow {
        hwnd,
        title,
        pid,
        width: width as u32,
        height: height as u32,
    })
}

/// macOS：CGWindowID 解析 + `CGWindowListCopyWindowInfo` 读取窗口身份与尺寸
/// （ADR-008 M4；bounds 为全局坐标，宽高直接可用）。
#[cfg(target_os = "macos")]
pub fn resolve_window(
    window_title: Option<&str>,
    app_id: Option<&str>,
) -> Result<PreviewWindow, String> {
    let (hwnd, _) = crate::app_discovery::resolve_window_handle(window_title, app_id)?;
    let window_id =
        u32::try_from(hwnd).map_err(|_| format!("preview: invalid window id {hwnd}"))?;
    let infos = crate::ax_api::copy_window_infos()?;
    let info = infos
        .iter()
        .find(|info| info.window_id == window_id)
        .ok_or("preview: target window is no longer capturable")?;
    let (width, height) = (info.bounds[2], info.bounds[3]);
    if width <= 0 || height <= 0 {
        return Err("preview: window has no drawable area".to_string());
    }
    Ok(PreviewWindow {
        hwnd,
        title: info.title.clone().unwrap_or_default(),
        pid: info.pid,
        width: width as u32,
        height: height as u32,
    })
}

/// 非 Windows/macOS 平台无窗口级预览能力。
#[cfg(not(any(windows, target_os = "macos")))]
pub fn resolve_window(
    _window_title: Option<&str>,
    _app_id: Option<&str>,
) -> Result<PreviewWindow, String> {
    Err("window preview is only supported on Windows and macOS".to_string())
}

/// 抓取单帧并编码为预览帧（调用方在阻塞线程池执行，GDI 调用不进异步轮询线程）。
#[cfg(windows)]
pub fn capture_preview_frame(hwnd: isize) -> Result<PreviewFrame, FrameFailure> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

    let handle = hwnd as HWND;
    // SAFETY: hwnd 由 resolve_window（EnumWindows 枚举）给出，IsWindow/IsIconic
    // 为只读查询，对失效句柄返回 0，不产生 UB。
    if unsafe { IsWindow(handle) } == 0 {
        return Err(FrameFailure::Closed);
    }
    // SAFETY: 同上，最小化仅是把窗口移出屏幕（IsWindowVisible 仍为真），
    // 必须显式检查（与 window_capture 拒绝逻辑一致）。
    if unsafe { IsIconic(handle) } != 0 {
        return Err(FrameFailure::Minimized);
    }
    let Some((pid, title)) = probe_window(hwnd) else {
        return Err(FrameFailure::Capture(
            "preview: failed to query window identity".to_string(),
        ));
    };
    let frame = crate::window_capture::capture_window(hwnd).map_err(FrameFailure::Capture)?;
    let image = RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
        .ok_or_else(|| FrameFailure::Capture("preview: frame buffer size mismatch".to_string()))?;
    let (width, height) = scaled_size(frame.width, frame.height, PREVIEW_MAX_EDGE);
    let scaled = if (width, height) == (frame.width, frame.height) {
        image
    } else {
        imageops::resize(&image, width, height, imageops::FilterType::Triangle)
    };
    let jpeg = encode_jpeg(scaled).map_err(FrameFailure::Capture)?;
    Ok(PreviewFrame {
        jpeg,
        width,
        height,
        original_width: frame.width,
        original_height: frame.height,
        title,
        pid,
    })
}

/// macOS：`CGWindowListCopyWindowInfo` 分类窗口状态（Closed/Minimized），再走
/// 共享的 CGWindowListCreateImage 抓图 + 缩放 + JPEG 编码路径（ADR-008 M4）。
#[cfg(target_os = "macos")]
pub fn capture_preview_frame(hwnd: isize) -> Result<PreviewFrame, FrameFailure> {
    let window_id = u32::try_from(hwnd)
        .map_err(|_| FrameFailure::Capture(format!("preview: invalid window id {hwnd}")))?;
    let infos = crate::ax_api::copy_window_infos().map_err(FrameFailure::Capture)?;
    let Some(info) = infos.iter().find(|info| info.window_id == window_id) else {
        return Err(FrameFailure::Closed);
    };
    if !info.on_screen {
        return Err(FrameFailure::Minimized);
    }
    let title = info.title.clone().unwrap_or_default();
    let pid = info.pid;
    let frame = crate::window_capture::capture_window(hwnd).map_err(FrameFailure::Capture)?;
    let image = RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
        .ok_or_else(|| FrameFailure::Capture("preview: frame buffer size mismatch".to_string()))?;
    let (width, height) = scaled_size(frame.width, frame.height, PREVIEW_MAX_EDGE);
    let scaled = if (width, height) == (frame.width, frame.height) {
        image
    } else {
        imageops::resize(&image, width, height, imageops::FilterType::Triangle)
    };
    let jpeg = encode_jpeg(scaled).map_err(FrameFailure::Capture)?;
    Ok(PreviewFrame {
        jpeg,
        width,
        height,
        original_width: frame.width,
        original_height: frame.height,
        title,
        pid,
    })
}

/// 非 Windows/macOS 平台无窗口级预览能力。
#[cfg(not(any(windows, target_os = "macos")))]
pub fn capture_preview_frame(_hwnd: isize) -> Result<PreviewFrame, FrameFailure> {
    Err(FrameFailure::Capture(
        "window preview is only supported on Windows and macOS".to_string(),
    ))
}

/// 读取窗口所属进程 pid 与标题（不校验可见性：预览跟随已授权窗口，遮挡/
/// 最小化由捕获路径分类，标题为空也允许）。
///
/// # Safety
/// 调用方须保证 `hwnd` 来自枚举接口且捕获期间未被并发销毁（失效句柄的
/// 查询返回 0/空值，安全地表现为 `None`）。
#[cfg(windows)]
fn probe_window(hwnd: isize) -> Option<(u32, String)> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let handle = hwnd as HWND;
    let mut pid = 0u32;
    // SAFETY: pid 指向栈上 u32，调用写入所属进程 PID；失效句柄得 0。
    unsafe { GetWindowThreadProcessId(handle, &mut pid) };
    if pid == 0 {
        return None;
    }
    // 标题长度未知，按上限读入后按实际写入截断（与 app_discovery 同法）。
    let mut buffer = [0u16; 512];
    // SAFETY: buffer 容量 512，GetWindowTextW 至多写入 512 个 u16 并截断。
    let copied = unsafe { GetWindowTextW(handle, buffer.as_mut_ptr(), buffer.len() as i32) };
    let title = if copied <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..(copied as usize)])
    };
    Some((pid, title))
}

/// 读取窗口屏幕矩形（DPI 感知上下文由调用方先切换）。
///
/// # Safety
/// 同 [`probe_window`]：失效句柄查询返回失败，表现为 `None`。
#[cfg(windows)]
fn window_rect(hwnd: isize) -> Option<windows_sys::Win32::Foundation::RECT> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let handle = hwnd as HWND;
    let mut rect = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: rect 指向栈上 RECT，调用成功时写入窗口矩形。
    let ok = unsafe { GetWindowRect(handle, &mut rect) };
    (ok != 0).then_some(rect)
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
