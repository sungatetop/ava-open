//! macOS AX（Accessibility）与 CGWindowList 的 C API 声明层（ADR-008 macOS 后端）。
//!
//! 纯 C API 路线（`docs/ava-computer/solutions/macos-ax-backend-plan.md` D1）：
//! AX 位于 ApplicationServices/HIServices、窗口枚举位于 CoreGraphics，均为
//! C 接口，`extern` 直接声明即可，不引入 objc2/AppKit。CF 类型复用
//! `core-foundation`（screenshots → core-graphics 已引入同代传递依赖）。
//!
//! 文件内两条 cfg 边界：
//! - 顶部错误码常量与 `ax_error_message` 映射是纯数据，跨平台编译供单测与
//!   后续模块复用（非 macOS 平台标注 `allow(dead_code)`）；
//! - `imp` 子模块仅 `target_os = "macos"` 编译，含 extern 声明与运行时封装。

/// kAXErrorSuccess（AXError.h）：调用成功。
pub(crate) const AX_ERROR_SUCCESS: i32 = 0;
/// kAXErrorFailure：系统内部错误。
pub(crate) const AX_ERROR_FAILURE: i32 = -25200;
/// kAXErrorIllegalArgument：非法参数（元素类型不符等）。
pub(crate) const AX_ERROR_ILLEGAL_ARGUMENT: i32 = -25201;
/// kAXErrorInvalidUIElement：元素已失效（窗口关闭、元素销毁）。
pub(crate) const AX_ERROR_INVALID_UI_ELEMENT: i32 = -25202;
/// kAXErrorCannotComplete：应用正忙或通信中断（可重试）。
pub(crate) const AX_ERROR_CANNOT_COMPLETE: i32 = -25204;
/// kAXErrorAttributeUnsupported：元素不支持该属性。
pub(crate) const AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
/// kAXErrorActionUnsupported：元素不支持该动作。
pub(crate) const AX_ERROR_ACTION_UNSUPPORTED: i32 = -25206;
/// kAXErrorParameterizedAttributeUnsupported：元素不支持该参数化属性。
pub(crate) const AX_ERROR_PARAMETERIZED_ATTRIBUTE_UNSUPPORTED: i32 = -25211;
/// kAXErrorNotImplemented：应用未实现该能力。
pub(crate) const AX_ERROR_NOT_IMPLEMENTED: i32 = -25212;
/// kAXErrorAPIDisabled：辅助功能（Accessibility）权限未授予。
pub(crate) const AX_ERROR_API_DISABLED: i32 = -25216;
/// kAXErrorNoValue：属性存在但当前无值。
pub(crate) const AX_ERROR_NO_VALUE: i32 = -25217;

/// AX 错误码 → 可诊断消息（模型面）。未知错误码给出原文数值，保证可排查。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn ax_error_message(error: i32) -> &'static str {
    match error {
        AX_ERROR_SUCCESS => "success",
        AX_ERROR_FAILURE => "AX internal failure",
        AX_ERROR_ILLEGAL_ARGUMENT => "AX illegal argument",
        AX_ERROR_INVALID_UI_ELEMENT => "AX element is no longer valid (window closed?)",
        AX_ERROR_CANNOT_COMPLETE => "AX cannot complete (target app busy); retry may succeed",
        AX_ERROR_ATTRIBUTE_UNSUPPORTED => "AX attribute unsupported by the target element",
        AX_ERROR_ACTION_UNSUPPORTED => "AX action unsupported by the target element",
        AX_ERROR_PARAMETERIZED_ATTRIBUTE_UNSUPPORTED => {
            "AX parameterized attribute unsupported by the target element"
        }
        AX_ERROR_NOT_IMPLEMENTED => "AX not implemented by the target app",
        AX_ERROR_API_DISABLED => {
            "accessibility permission denied; grant ava Accessibility \
             access (System Settings → Privacy & Security → Accessibility)"
        }
        AX_ERROR_NO_VALUE => "AX attribute has no value",
        _ => "unknown AX error",
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::*;

#[cfg(target_os = "macos")]
mod imp {
    use super::AX_ERROR_SUCCESS;
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::{CFData, CFDataRef};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::{CFNumber, CFNumberRef};
    use core_foundation::string::{CFString, CFStringRef};

    /// AX 元素引用（`AXUIElementRef`，CoreFoundation 对象）。
    pub(crate) type AXUIElementRef = CFTypeRef;
    /// CFIndex（macOS 上为 `isize`）。
    pub(crate) type CFIndex = isize;

    // ===== ApplicationServices（HIServices）：AX 基础 API =====
    //
    // 全部返回 `AXError`（i32）；`Copy*` 系列的出参对象为 Create-Rule（+1），
    // 由调用方经 `core_foundation` 的 `wrap_under_create_rule` 接管释放。
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        /// 应用 pid → AX 根元素（Create-Rule，+1 引用）。
        pub(crate) fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
        /// 读单个属性值（Create-Rule 出参；无值时 `*value` 置空）。
        pub(crate) fn AXUIElementCopyAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: *mut CFTypeRef,
        ) -> i32;
        /// 按范围批量读数组型属性（Create-Rule 出参数组）。
        pub(crate) fn AXUIElementCopyAttributeValues(
            element: AXUIElementRef,
            attribute: CFStringRef,
            index: CFIndex,
            max_values: CFIndex,
            values: *mut CFArrayRef,
        ) -> i32;
        /// 读数组型属性的元素总数。
        pub(crate) fn AXUIElementGetAttributeValueCount(
            element: AXUIElementRef,
            attribute: CFStringRef,
            count: *mut CFIndex,
        ) -> i32;
        /// 写属性值（setter 类动作，M3；以及 `AXManualAccessibility` 懒加载）。
        pub(crate) fn AXUIElementSetAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: CFTypeRef,
        ) -> i32;
        /// 对元素执行一个 AX 动作（如 `AXPress`、`AXConfirm`、`AXRaise`）。
        pub(crate) fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
        /// 设置该元素后续调用的消息超时（秒），防止忙应用拖死调用线程。
        pub(crate) fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout: f64);
        /// 当前进程是否已获辅助功能权限（不弹系统弹窗）。
        pub(crate) fn AXIsProcessTrusted() -> u8;
        /// 从 `AXValue` 对象读出原始 payload（CGPoint 为两个 f64，CGSize 同）。
        ///
        /// `AXValueGetValue` 未见于公开头文件，但为 HIServices 的稳定导出符号
        /// （与 AXUIElement* 同一 C API 家族，多年未变），是纯 C 路线下读取
        /// `AXPosition`/`AXSize` 的唯一途径；若未来失效，`bbox` 读取返回 None
        /// 降级为无坐标快照，不影响树遍历本身。
        pub(crate) fn AXValueGetValue(value: CFTypeRef, value_type: u32, out: *mut [f64; 2])
            -> i32;
    }

    /// `kAXValueCGPointType`。
    pub(crate) const AX_VALUE_TYPE_POINT: u32 = 1;
    /// `kAXValueCGSizeType`。
    pub(crate) const AX_VALUE_TYPE_SIZE: u32 = 2;

    /// 从 `AXPosition` 属性值读出 `(x, y)` 物理像素坐标。
    pub(crate) fn ax_value_point(value: CFTypeRef) -> Option<[f64; 2]> {
        let mut out = [0.0f64; 2];
        // SAFETY: out 为栈上 [f64; 2]，AXValueGetValue 按 value_type 填充。
        let ok = unsafe { AXValueGetValue(value, AX_VALUE_TYPE_POINT, &mut out) };
        (ok == AX_ERROR_SUCCESS).then_some(out)
    }

    /// 从 `AXSize` 属性值读出 `(width, height)` 物理像素尺寸。
    pub(crate) fn ax_value_size(value: CFTypeRef) -> Option<[f64; 2]> {
        let mut out = [0.0f64; 2];
        // SAFETY: 同上，size 亦为两个 f64 的 payload。
        let ok = unsafe { AXValueGetValue(value, AX_VALUE_TYPE_SIZE, &mut out) };
        (ok == AX_ERROR_SUCCESS).then_some(out)
    }

    // ===== CoreGraphics：窗口列表枚举、窗口级截图与 CGEvent 注入（M5）=====
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        /// 当前进程是否已获屏幕录制权限（不弹系统弹窗，macOS 10.15+）。
        pub(crate) fn CGPreflightScreenCaptureAccess() -> bool;
        /// 拷贝窗口信息字典数组（Create-Rule，+1 引用）。
        pub(crate) fn CGWindowListCopyWindowInfo(
            option: u32,
            relative_to_window: u32,
        ) -> CFArrayRef;
        /// 抓取窗口图像（Create-Rule，+1 引用；需屏幕录制权限）。
        ///
        /// 10.14 起被标记 deprecated，但 ScreenCaptureKit 替代方案依赖 objc2 运行时，
        /// 与 D1 纯 C 路线冲突；该符号仍在官方维护、行为稳定，按 plan 文档决议继续使用。
        pub(crate) fn CGWindowListCreateImage(
            bounds: CGRect,
            list_option: u32,
            window_id: u32,
            image_option: u32,
        ) -> CGImageRef;
        pub(crate) fn CGImageGetWidth(image: CGImageRef) -> usize;
        pub(crate) fn CGImageGetHeight(image: CGImageRef) -> usize;
        pub(crate) fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
        pub(crate) fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
        pub(crate) fn CGImageGetDataProvider(image: CGImageRef) -> CGDataProviderRef;
        /// 拷贝 provider 的完整像素数据（Create-Rule，+1 引用）。
        pub(crate) fn CGDataProviderCopyData(provider: CGDataProviderRef) -> CFDataRef;
        /// 与 `CGWindowListCreateImage` 的 Create-Rule 配对释放。
        pub(crate) fn CGImageRelease(image: CGImageRef);

        // ===== CGEvent：后台注入与输入空闲探测（M5）=====
        //
        // 事件对象同样遵循 Create-Rule（+1 引用），由调用方经
        // `CFType::wrap_under_create_rule` 接管，Drop 自动 CFRelease。
        /// 事件源（`kCGEventSourceState*` 为 u32）。
        pub(crate) fn CGEventSourceCreate(state_id: u32) -> CGEventSourceRef;
        /// 键盘事件（Create-Rule；virtual_key 为 Carbon keycode）。
        pub(crate) fn CGEventCreateKeyboardEvent(
            source: CGEventSourceRef,
            virtual_key: u16,
            key_down: bool,
        ) -> CGEventRef;
        /// 设置修饰键标志（`kCGEventFlagMask*` 的 u64 位掩码）。
        pub(crate) fn CGEventSetFlags(event: CGEventRef, flags: u64);
        /// 以 Unicode 字符串覆盖键盘事件的字符载荷（文本注入用，keycode 传 0）。
        pub(crate) fn CGEventKeyboardSetUnicodeString(
            event: CGEventRef,
            string_length: u64,
            unicode_string: *const u16,
        );
        /// 鼠标事件（Create-Rule；位置为全局逻辑点）。
        pub(crate) fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> CGEventRef;
        /// 写整型字段（如 `kCGMouseEventClickState` 表达双击配对）。
        pub(crate) fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        /// 滚轮事件（Create-Rule；C 可变参数，wheel_count 决定读取轮数）。
        pub(crate) fn CGEventCreateScrollWheelEvent(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            ...
        ) -> CGEventRef;
        /// 改写事件位置（滚轮等 Create 时不带坐标的事件）。
        pub(crate) fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
        /// 定向投递到目标进程（不进 HID 流，不移动真实光标、不抢焦点）。
        pub(crate) fn CGEventPostToPid(pid: i32, event: CGEventRef);
        /// 距上一次 HID 输入的秒数；事件源不可用时返回 NaN/负值。
        pub(crate) fn CGEventSourceSecondsSinceLastEventType(
            state_id: u32,
            event_type: u32,
        ) -> f64;
    }

    /// `CGEventRef` / `CGEventSourceRef`（CoreFoundation 对象指针）。
    pub(crate) type CGEventRef = CFTypeRef;
    pub(crate) type CGEventSourceRef = CFTypeRef;

    /// `CGPoint`（CoreGraphics 几何点，全局逻辑坐标）。
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct CGPoint {
        pub x: f64,
        pub y: f64,
    }

    /// `kCGEventSourceStateCombinedSessionState`。
    pub(crate) const CG_EVENT_SOURCE_STATE_COMBINED_SESSION: u32 = 0;
    /// `kCGEventSourceStateHIDSystemState`（空闲探测读 HID 层口径）。
    pub(crate) const CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: u32 = 1;
    /// `kCGAnyInputEventType`：一次查询覆盖全部 HID 输入事件类型。
    pub(crate) const CG_EVENT_ANY_INPUT_EVENT_TYPE: u32 = u32::MAX;
    /// `kCGScrollEventUnitLine`（滚动单位 = 行）。
    pub(crate) const CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

    /// `kCGWindowListOptionIncludingWindow`：仅抓取指定窗口本身（不含其阴影）。
    pub(crate) const CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW: u32 = 1 << 1;
    /// `kCGWindowImageDefault`：默认图像选项（32 位 BGRA）。
    pub(crate) const CG_WINDOW_IMAGE_DEFAULT: u32 = 0;

    /// `CGRect`（CoreGraphics 几何，全 f64）。
    #[repr(C)]
    pub(crate) struct CGRect {
        pub origin: [f64; 2],
        pub size: [f64; 2],
    }

    /// `CGImageRef` / `CGDataProviderRef`（CoreFoundation 对象指针）。
    pub(crate) type CGImageRef = CFTypeRef;
    pub(crate) type CGDataProviderRef = CFTypeRef;

    /// `CGRectNull` 等价常量（origin=(inf,inf), size=(0,0)）：指示
    /// `CGWindowListCreateImage` 抓取 `list_option` 选定窗口的完整 bounds。
    pub(crate) fn cg_rect_null() -> CGRect {
        CGRect {
            origin: [f64::INFINITY, f64::INFINITY],
            size: [0.0, 0.0],
        }
    }

    /// `kCGWindowListOptionOnScreenOnly`：仅当前屏幕上可见的窗口。
    /// 暂无调用点（列表语义取全量后由业务过滤），保留以备后续按需启用。
    #[allow(dead_code)]
    pub(crate) const CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
    /// `kCGWindowListExcludeDesktopElements`：排除桌面元素（壁纸/桌面图标层）。
    pub(crate) const CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
    /// `kCGNullWindowID`。
    pub(crate) const CG_NULL_WINDOW_ID: u32 = 0;

    /// 窗口信息字典键（CoreGraphics 常量的字符串值）。
    const KEY_WINDOW_NUMBER: &str = "kCGWindowNumber";
    const KEY_OWNER_PID: &str = "kCGWindowOwnerPID";
    const KEY_OWNER_NAME: &str = "kCGWindowOwnerName";
    const KEY_WINDOW_NAME: &str = "kCGWindowName";
    const KEY_IS_ONSCREEN: &str = "kCGWindowIsOnscreen";
    const KEY_LAYER: &str = "kCGWindowLayer";
    const KEY_WINDOW_BOUNDS: &str = "kCGWindowBounds";

    /// 一条 `CGWindowListCopyWindowInfo` 结果（纯数据，便于单测过滤逻辑）。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct CgWindowInfo {
        /// `kCGWindowNumber`：窗口号（截图与事件 stamp 的窗口身份）。
        pub window_id: u32,
        /// `kCGWindowOwnerPID`：所属进程。
        pub pid: u32,
        /// `kCGWindowName`：标题。macOS 10.15+ 需屏幕录制权限，缺失时为 `None`。
        pub title: Option<String>,
        /// `kCGWindowOwnerName`：进程名（诊断兜底）。
        pub owner_name: Option<String>,
        /// `kCGWindowLayer`：0 为普通窗口层。
        pub layer: i64,
        /// `kCGWindowIsOnscreen`：是否在屏（对齐 Windows 枚举排除最小化的语义）。
        pub on_screen: bool,
        /// `kCGWindowBounds`：窗口外框（全局坐标 x, y, width, height）。
        pub bounds: [i32; 4],
    }

    /// 枚举全部窗口信息（含最小化/其他 Space；调用方按 `on_screen`/`layer` 过滤）。
    ///
    /// 返回顺序即窗口层级顺序（最前在前），供「取前台窗口」语义使用。
    pub(crate) fn copy_window_infos() -> Result<Vec<CgWindowInfo>, String> {
        // SAFETY: 返回 Create-Rule CFArray，由 wrap_under_create_rule 接管释放。
        let raw = unsafe {
            CGWindowListCopyWindowInfo(CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, CG_NULL_WINDOW_ID)
        };
        if raw.is_null() {
            return Err("CGWindowListCopyWindowInfo failed".to_string());
        }
        let array = unsafe { CFArray::<CFType>::wrap_under_create_rule(raw) };
        let mut infos = Vec::with_capacity(array.len() as usize);
        for item in &array {
            // SAFETY: item 为 CFDictionaryRef，数组元素在 array 生命周期内有效，
            // wrap_under_get_rule 仅 retain 不夺取所有权。
            let dict = unsafe {
                CFDictionary::<CFType, CFType>::wrap_under_get_rule(
                    item.as_CFTypeRef() as CFDictionaryRef
                )
            };
            infos.push(CgWindowInfo {
                window_id: dict_number(&dict, KEY_WINDOW_NUMBER).unwrap_or(0) as u32,
                pid: dict_number(&dict, KEY_OWNER_PID).unwrap_or(0) as u32,
                title: dict_string(&dict, KEY_WINDOW_NAME),
                owner_name: dict_string(&dict, KEY_OWNER_NAME),
                layer: dict_number(&dict, KEY_LAYER).unwrap_or(0),
                on_screen: dict_is_true(&dict, KEY_IS_ONSCREEN),
                bounds: dict_bounds(&dict, KEY_WINDOW_BOUNDS).unwrap_or([0; 4]),
            });
        }
        Ok(infos)
    }

    /// 从窗口信息字典读字符串值（键值类型契约由 CGWindowList 文档保证）。
    fn dict_string(dict: &CFDictionary<CFType, CFType>, key: &str) -> Option<String> {
        let key = CFString::new(key).into_CFType();
        let value = dict.find(&key)?;
        // SAFETY: kCGWindowName/kCGWindowOwnerName 的值恒为 CFString，
        // wrap_under_get_rule 借用不接管释放。
        let s = unsafe { CFString::wrap_under_get_rule(value.as_CFTypeRef() as CFStringRef) };
        Some(s.to_string())
    }

    /// 从窗口信息字典读数值。
    fn dict_number(dict: &CFDictionary<CFType, CFType>, key: &str) -> Option<i64> {
        let key = CFString::new(key).into_CFType();
        let value = dict.find(&key)?;
        // SAFETY: 值应为 CFNumber，借用语义同上。
        unsafe { CFNumber::wrap_under_get_rule(value.as_CFTypeRef() as CFNumberRef) }.to_i64()
    }

    /// 判断字典布尔值（`kCGWindowIsOnscreen` 等为 CFBoolean 单例）。
    fn dict_is_true(dict: &CFDictionary<CFType, CFType>, key: &str) -> bool {
        let key = CFString::new(key).into_CFType();
        dict.find(&key)
            .is_some_and(|value| value.as_CFTypeRef() == CFBoolean::true_value().as_CFTypeRef())
    }

    /// 解析 `kCGWindowBounds`（嵌套字典 `{X, Y, Width, Height}`，值为 CFNumber）。
    fn dict_bounds(dict: &CFDictionary<CFType, CFType>, key: &str) -> Option<[i32; 4]> {
        let key = CFString::new(key).into_CFType();
        let value = dict.find(&key)?;
        // SAFETY: kCGWindowBounds 的值恒为 CFDictionary，借用语义同上。
        let bounds = unsafe {
            CFDictionary::<CFType, CFType>::wrap_under_get_rule(
                value.as_CFTypeRef() as CFDictionaryRef,
            )
        };
        let component = |name: &str| i32::try_from(dict_number(&bounds, name).unwrap_or(0)).ok();
        Some([
            component("X")?,
            component("Y")?,
            component("Width")?,
            component("Height")?,
        ])
    }

    /// 当前进程是否已获辅助功能权限（权限引导与门禁用，D4）。
    pub(crate) fn accessibility_trusted() -> bool {
        // SAFETY: 无参数调用，返回 Boolean（u8）。
        unsafe { AXIsProcessTrusted() != 0 }
    }

    /// 当前进程是否已获屏幕录制权限（只读检测，不触发系统弹窗）。
    pub(crate) fn screen_capture_access_granted() -> bool {
        // SAFETY: 无参数调用，返回 C bool。
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    /// 抓取窗口原始像素（BGRA，32bpp，行间可能带对齐 padding）。
    ///
    /// 返回 `(紧凑逐行的 BGRA 字节, width, height)`——注意这里不做行内去 padding
    /// 之外的转换；BGRA→RGBA 由调用方（window_capture）完成。
    pub(crate) fn capture_window_image(window_id: u32) -> Result<(Vec<u8>, usize, usize), String> {
        // SAFETY: Create-Rule CGImage，读完后 CGImageRelease；provider 数据
        // 由 CFData wrap_under_create_rule 接管释放。
        let image = unsafe {
            CGWindowListCreateImage(
                cg_rect_null(),
                CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW,
                window_id,
                CG_WINDOW_IMAGE_DEFAULT,
            )
        };
        if image.is_null() {
            return Err(
                "CGWindowListCreateImage returned no image; grant ava Screen Recording access \
                 (System Settings → Privacy & Security → Screen Recording) or the window may \
                 have closed."
                    .to_string(),
            );
        }
        let width = unsafe { CGImageGetWidth(image) };
        let height = unsafe { CGImageGetHeight(image) };
        let bits = unsafe { CGImageGetBitsPerPixel(image) };
        let bytes_per_row = unsafe { CGImageGetBytesPerRow(image) };
        if width == 0 || height == 0 {
            unsafe { CGImageRelease(image) };
            return Err(format!("window {window_id} has no drawable area"));
        }
        if bits != 32 {
            unsafe { CGImageRelease(image) };
            return Err(format!(
                "window {window_id} image has unexpected {bits}bpp pixel format"
            ));
        }
        let provider = unsafe { CGImageGetDataProvider(image) };
        let data = unsafe { CGDataProviderCopyData(provider) };
        let copied = !data.is_null();
        let pixels = if copied {
            let data = unsafe { CFData::wrap_under_create_rule(data) };
            data.bytes().to_vec()
        } else {
            Vec::new()
        };
        unsafe { CGImageRelease(image) };
        if !copied {
            return Err(format!("failed to copy pixel data for window {window_id}"));
        }
        let pixels = compact_rows(&pixels, bytes_per_row, width, height);
        Ok((pixels, width, height))
    }

    /// 去除行间对齐 padding：按 `bytes_per_row` 逐行截取 `width * 4` 字节。
    ///
    /// `bytes_per_row` 小于行长时（异常数据）退回整体截断，避免 panic。
    pub(crate) fn compact_rows(
        pixels: &[u8],
        bytes_per_row: usize,
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        let row_len = width.saturating_mul(4);
        if bytes_per_row >= row_len {
            let mut out = Vec::with_capacity(height.saturating_mul(row_len));
            for row in 0..height {
                if let Some(slice) = pixels.get(row * bytes_per_row..row * bytes_per_row + row_len)
                {
                    out.extend_from_slice(slice);
                }
            }
            out
        } else {
            pixels
                .get(..height.saturating_mul(row_len))
                .unwrap_or(pixels)
                .to_vec()
        }
    }

    /// 只取窗口截图的物理像素尺寸（不拷贝像素，后台坐标 Retina 标定用，M5）。
    pub(crate) fn capture_window_dimensions(window_id: u32) -> Result<(usize, usize), String> {
        // SAFETY: 同 capture_window_image，Create-Rule 由 CGImageRelease 配对。
        let image = unsafe {
            CGWindowListCreateImage(
                cg_rect_null(),
                CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW,
                window_id,
                CG_WINDOW_IMAGE_DEFAULT,
            )
        };
        if image.is_null() {
            return Err(format!(
                "could not capture window {window_id} to calibrate coordinates; grant ava \
                 Screen Recording access or verify the window still exists"
            ));
        }
        let width = unsafe { CGImageGetWidth(image) };
        let height = unsafe { CGImageGetHeight(image) };
        unsafe { CGImageRelease(image) };
        if width == 0 || height == 0 {
            return Err(format!("window {window_id} has no drawable area"));
        }
        Ok((width, height))
    }

    /// 距上一次用户输入的秒数（HID 口径；`kCGAnyInputEventType` 覆盖键鼠全部类型）。
    ///
    /// 返回 NaN/负值表示事件源不可用 → 归一为 `None`（上层 fail-open）。
    /// `CGEventPostToPid` 的后台注入不进 HID 流，不会污染本读数；系统路径的
    /// enigo 注入（`CGEventPost`）仍会清零——Phase 1 已知差异，见 ADR-008。
    pub(crate) fn idle_seconds_since_last_input() -> Option<f64> {
        // SAFETY: 纯查询调用，无指针参数。
        let seconds = unsafe {
            CGEventSourceSecondsSinceLastEventType(
                CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE,
                CG_EVENT_ANY_INPUT_EVENT_TYPE,
            )
        };
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
    }

    /// 进程 pid → 可执行文件完整路径（`proc_pidpath`，libSystem）。
    ///
    /// macOS 上无 `QueryFullProcessImageNameW` 对应高层 API，`proc_pidpath` 是
    /// 同语义 C 接口（libproc.h，随 libSystem 链接，无需显式 framework）。
    pub(crate) fn process_path(pid: u32) -> Option<String> {
        let mut buffer = vec![0u8; 4 * 1024];
        // SAFETY: buffer 容量以 size 告知，pid 来自窗口枚举结果。
        let len = unsafe { proc_pidpath(pid as i32, buffer.as_mut_ptr(), buffer.len() as u32) };
        if len <= 0 {
            return None;
        }
        buffer.truncate(len as usize);
        String::from_utf8(buffer).ok()
    }

    // libproc（libSystem 直接符号）。
    extern "C" {
        pub(crate) fn proc_pidpath(pid: i32, buffer: *mut u8, size: u32) -> i32;
    }
}

// imp 内的纯逻辑单测仅随 macOS 后端编译（Windows 下无对应实现）。
#[cfg(all(test, target_os = "macos"))]
#[path = "ax_api_tests.rs"]
mod tests;
