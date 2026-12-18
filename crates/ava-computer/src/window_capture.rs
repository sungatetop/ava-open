//! 窗口级截图（Windows）：按 HWND 直接抓取单个窗口像素。
//!
//! 优先 `PrintWindow(PW_RENDERFULLCONTENT)`（可截被遮挡/后台窗口），失败回退
//! `BitBlt` 屏幕拷贝；抓取前把当前线程切到 Per-Monitor-V2 DPI 感知，保证
//! `GetWindowRect` 返回物理像素，避免高 DPI 下按逻辑像素裁剪出空白边。
//!
//! 见 `docs/ava-computer/decisions/adr-007-window-level-screenshot.md`。

/// 一帧窗口像素：RGBA8、自上而下（行优先，每像素 4 字节）+ 尺寸。
///
/// 非 Windows 平台仅由单测使用，标注 `allow(dead_code)` 以免跨平台构建告警。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct WindowFrame {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 窗口矩形 → `(width, height)`；非正尺寸视为不可截图（最小化/零尺寸窗口）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn rect_size(left: i32, top: i32, right: i32, bottom: i32) -> Option<(i32, i32)> {
    let width = right - left;
    let height = bottom - top;
    if width > 0 && height > 0 {
        Some((width, height))
    } else {
        None
    }
}

/// BGRA（自上而下）就地转 RGBA，并把 alpha 置满。
///
/// GDI 的 32 位 DIB 只写 BGR，alpha 字节恒为 0；不置满会导致 JPEG/PNG 编码
/// 后整图透明。
pub(crate) fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}

/// 抓取指定窗口（`hwnd` 为 `isize` 形态的窗口句柄）。
/// macOS：`hwnd` 即 `CGWindowID`，走 `CGWindowListCreateImage`（ADR-008 M4）。
///
/// 最小化窗口在窗口列表中 `on_screen=false`；已关闭窗口会从列表消失——
/// 两种状态在抓图前先判定，给出与 Windows 对齐的错误文案。
#[cfg(target_os = "macos")]
pub(crate) fn capture_window(hwnd: isize) -> Result<WindowFrame, String> {
    if hwnd == 0 {
        // 与 Windows GDI 路径对齐：空窗口 id 前置判定（0 不是合法 CGWindowID）。
        return Err("window capture: empty window handle".to_string());
    }
    let window_id = u32::try_from(hwnd)
        .map_err(|_| format!("invalid window id {hwnd} for macOS capture"))?;
    let infos = crate::ax_api::copy_window_infos()?;
    match infos.iter().find(|info| info.window_id == window_id) {
        None => {
            return Err(format!(
                "target window (window id {window_id}) no longer exists; it may have closed"
            ));
        }
        Some(info) if !info.on_screen => {
            return Err(format!(
                "target window (window id {window_id}) is minimized; restore it before capture"
            ));
        }
        _ => {}
    }
    let (mut pixels, width, height) = crate::ax_api::capture_window_image(window_id)?;
    bgra_to_rgba(&mut pixels);
    Ok(WindowFrame {
        pixels,
        width: width as u32,
        height: height as u32,
    })
}

/// Windows：GDI `PrintWindow` + DIB（既有实现）。
#[cfg(windows)]
pub(crate) fn capture_window(hwnd: isize) -> Result<WindowFrame, String> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetWindowDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    use windows_sys::Win32::UI::WindowsAndMessaging::PW_RENDERFULLCONTENT;

    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    if hwnd == 0 {
        return Err("window capture: empty window handle".to_string());
    }
    let hwnd = hwnd as HWND;

    // 最小化窗口的 `GetWindowRect` 返回 (-32000,-32000) 处的哨兵矩形，尺寸仍是
    // 正数（实测 160x28），单靠 `rect_size` 判不出来，会静默截出一张只剩标题栏
    // 按钮的碎图。这里显式拒绝，错误里给出可执行动作（不自动还原窗口）。
    // SAFETY: hwnd 来自窗口枚举结果，只读窗口状态。
    if unsafe { IsIconic(hwnd) } != 0 {
        return Err(
            "target window is minimized; restore it (or use its app_id after restoring) and retry"
                .to_string(),
        );
    }

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: hwnd 由调用方给出（窗口枚举结果），rect 指向栈上 RECT。
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return Err("GetWindowRect failed: the target window may have closed".to_string());
    }
    let Some((width, height)) = rect_size(rect.left, rect.top, rect.right, rect.bottom) else {
        return Err(format!(
            "target window has no drawable area ({}x{}); it may be minimized",
            rect.right - rect.left,
            rect.bottom - rect.top
        ));
    };

    // SAFETY: 句柄/DC 均在下方成对释放；DIB 像素指针在 SelectObject 后由系统写入。
    unsafe {
        let source_dc = GetWindowDC(hwnd);
        if source_dc.is_null() {
            return Err("GetWindowDC failed for the target window".to_string());
        }
        let mem_dc = CreateCompatibleDC(source_dc);
        if mem_dc.is_null() {
            ReleaseDC(hwnd, source_dc);
            return Err("CreateCompatibleDC failed".to_string());
        }

        // 负高度 = 自上而下 DIB，省掉额外的行翻转。
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, source_dc);
            return Err("CreateDIBSection failed".to_string());
        }
        let previous = SelectObject(mem_dc, dib);

        if PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT) == 0
            && BitBlt(mem_dc, 0, 0, width, height, source_dc, 0, 0, SRCCOPY) == 0
        {
            SelectObject(mem_dc, previous);
            DeleteObject(dib);
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, source_dc);
            return Err(
                "both PrintWindow and BitBlt failed for the target window; retry, or take a full \
                 screen screenshot instead"
                    .to_string(),
            );
        }

        let len = (width as usize) * (height as usize) * 4;
        let mut pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
        SelectObject(mem_dc, previous);
        DeleteObject(dib);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, source_dc);

        bgra_to_rgba(&mut pixels);
        Ok(WindowFrame {
            pixels,
            width: width as u32,
            height: height as u32,
        })
    }
}

/// 按目标定位并抓取窗口：`app_id` 优先，其次 `window_title` 子串。
///
/// 返回 `(帧, 目标说明)`；目标说明进结果 JSON，便于模型确认截的是哪个窗口。
pub(crate) fn capture_by_target(
    window_title: Option<&str>,
    app_id: Option<&str>,
) -> Result<(WindowFrame, String), String> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let (hwnd, description) =
            crate::app_discovery::resolve_window_handle(window_title, app_id)?;
        Ok((capture_window(hwnd)?, description))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window_title, app_id);
        Err("window-level screenshot is only supported on Windows and macOS".to_string())
    }
}

/// 非 Windows/macOS 平台无窗口级截图能力（`PrintWindow`/`CGWindowListCreateImage`
/// 均未提供）。
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn capture_window(_hwnd: isize) -> Result<WindowFrame, String> {
    Err("window-level screenshot is only supported on Windows and macOS".to_string())
}

/// 线程 DPI 感知切换守卫：构造时切到 Per-Monitor-V2，析构时恢复原上下文。
///
/// 后台输入路由在几何采集阶段复用（保证读到物理像素，ADR-008 D2）。
#[cfg(windows)]
pub(crate) struct DpiAwarenessGuard(Option<windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT>);

#[cfg(windows)]
impl DpiAwarenessGuard {
    pub(crate) fn per_monitor_v2() -> Self {
        use windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext;
        use windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;

        // SAFETY: 仅切换当前线程的 DPI 感知上下文，返回值用于稍后恢复。
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self((!previous.is_null()).then_some(previous))
    }
}

#[cfg(windows)]
impl Drop for DpiAwarenessGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext;

        if let Some(previous) = self.0 {
            // SAFETY: previous 由 SetThreadDpiAwarenessContext 返回，仍是有效上下文。
            unsafe {
                SetThreadDpiAwarenessContext(previous);
            }
        }
    }
}

#[cfg(test)]
#[path = "window_capture_tests.rs"]
mod tests;
