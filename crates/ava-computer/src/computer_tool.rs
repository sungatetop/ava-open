//! `computer` 原子工具：屏幕截图 + 键鼠控制。
//!
//! 对齐 Anthropic computer use beta 规范，基于 `enigo`（键鼠模拟）与 `screenshots`（屏幕捕获）。
//! 高风险：直接操作系统桌面，`requires_approval` 置真，交由 ava 权限引擎审批。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Local;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse};
use futures_util::future::BoxFuture;
use screenshots::Screen;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::app_identity::AppConsentGate;
use crate::desktop_activity::enigo_settings;
use crate::input_gap::InputGap;
use crate::native_result;

/// 系统输入门控查询：返回当前是否允许系统级键鼠注入（设置页 `system_input_enabled`）。
///
/// 由业务层（`ava-server`）注入，读取用户分区的实时开关；缺省（未注入）视为允许，
/// 仅用于单测与不涉及设置的调用点。
pub type SystemInputGate = Arc<dyn Fn() -> bool + Send + Sync>;

/// 需要系统键鼠注入的 action 白名单（其余 `screenshot`/`wait`/`cursor_position` 为只读观测，
/// 不受门控）。
///
/// `cursor_position` 只读取光标位置（`enigo.location()`），不注入任何输入，因此不属于
/// 门控范围——门控的目的是防止 AI 抢用户键鼠，读位置不抢任何东西（ADR-002 D2 修订）。
pub(crate) const SYSTEM_INPUT_ACTIONS: [&str; 9] = [
    "key",
    "type",
    "mouse_move",
    "left_click",
    "left_click_drag",
    "right_click",
    "middle_click",
    "double_click",
    "scroll",
];

/// 只读观测 action 白名单：不注入任何输入，也不会改变桌面状态。
///
/// 与 [`SYSTEM_INPUT_ACTIONS`] 互补（12 个 action 全覆盖），供审批按「只读动作
/// 免授权」分级（ADR-018 D3）。
pub(crate) const READ_ONLY_ACTIONS: [&str; 3] = ["screenshot", "wait", "cursor_position"];

/// 小窗截图放大阈值（P2-3）：任一维度低于该尺寸即按 2x 放大，避免视觉模型读出空串。
const VISION_UPSCALE_MIN_WIDTH: u32 = 800;
const VISION_UPSCALE_MIN_HEIGHT: u32 = 600;
/// 小窗放大倍率。
const VISION_UPSCALE_FACTOR: u32 = 2;

/// 窗口尺寸是否低于视觉模型稳定识别的阈值。
fn needs_vision_upscale(width: u32, height: u32) -> bool {
    width < VISION_UPSCALE_MIN_WIDTH || height < VISION_UPSCALE_MIN_HEIGHT
}

/// RGBA 图像 → JPEG 字节。
fn encode_jpeg_rgba(image: screenshots::image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    screenshots::image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut Cursor::new(&mut buffer),
            screenshots::image::ImageFormat::Jpeg,
        )
        .map_err(|e| e.to_string())?;
    Ok(buffer)
}

/// CUA 窗口访问通知（ADR-008 D7 / ADR-015 D4）：一次窗口定向操作成功后上报，
/// 供业务层开启/续期该窗口的实时预览订阅。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowAccess {
    pub app_id: Option<String>,
    pub window_title: Option<String>,
}

/// 窗口访问回调：由业务层注入（ava-server 预览管线）。回调同步返回，实现方
/// 只做登记/转发，窗口枚举等重活自行转异步任务，避免拖慢工具执行。
pub type WindowAccessHook = std::sync::Arc<dyn Fn(&WindowAccess) + Send + Sync>;

/// 从工具参数提取窗口访问通知（仅窗口定向操作调用）。
fn window_access_from_args(arguments: &Value) -> WindowAccess {
    WindowAccess {
        app_id: arguments
            .get("app_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        window_title: arguments
            .get("window_title")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// `computer` 原子工具。
///
/// 持有截图落盘目录（系统缓存目录下的 `ava/screens/`，避免污染工作空间）与可选的
/// 系统输入门控（关闭时键鼠类 action 直接返回结构化错误，见 ADR-002）。
pub struct ComputerTool {
    screens_dir: PathBuf,
    system_input_gate: Option<SystemInputGate>,
    input_gap: Option<InputGap>,
    consent_gate: Option<AppConsentGate>,
    access_hook: Option<WindowAccessHook>,
}

impl ComputerTool {
    pub fn new(screens_dir: PathBuf) -> Self {
        Self {
            screens_dir,
            system_input_gate: None,
            input_gap: None,
            consent_gate: None,
            access_hook: None,
        }
    }

    /// 注入系统输入门控（关闭时键鼠类 action 返回 `SYSTEM_INPUT_DISABLED` 错误）。
    pub fn with_system_input_gate(mut self, gate: SystemInputGate) -> Self {
        self.system_input_gate = Some(gate);
        self
    }

    /// 注入 input-gap 检测（键鼠注入前等用户输入静默，ADR-006）。
    pub fn with_input_gap(mut self, gap: InputGap) -> Self {
        self.input_gap = Some(gap);
        self
    }

    /// 注入每应用授权门（后台输入路由 deny 短路用，ADR-008 D6；未注入时不做
    /// 每应用判定，仅靠工具级 `requires_approval` 审批卡兜底）。
    pub fn with_consent_gate(mut self, gate: AppConsentGate) -> Self {
        self.consent_gate = Some(gate);
        self
    }

    /// 注入窗口访问回调（ADR-008 D7 / ADR-015 D4）：后台输入路由成功、窗口级
    /// 截图成功时上报命中的窗口（deny 短路与失败不上报），供业务层订阅预览。
    pub fn with_access_hook(mut self, hook: WindowAccessHook) -> Self {
        self.access_hook = Some(hook);
        self
    }

    /// 截取主屏幕，返回 `(JPEG 字节, width, height)`。
    ///
    /// 多显示器下优先主屏（`is_primary`），避免 `Screen::all()` 首项恰好是副屏导致
    /// 模型看到的画面与真实操作焦点不一致。
    fn capture_screen() -> Result<(Vec<u8>, u32, u32), String> {
        let screens = Screen::all().map_err(|e| e.to_string())?;
        let screen = screens
            .iter()
            .find(|screen| screen.display_info.is_primary)
            .or_else(|| screens.first())
            .ok_or("No screens found")?;
        let image = screen.capture().map_err(|e| e.to_string())?;
        let width = image.width();
        let height = image.height();

        let mut buffer = Vec::new();
        let dyn_img = screenshots::image::DynamicImage::ImageRgba8(image);
        dyn_img
            .write_to(
                &mut Cursor::new(&mut buffer),
                screenshots::image::ImageFormat::Jpeg,
            )
            .map_err(|e| e.to_string())?;

        Ok((buffer, width, height))
    }

    /// 截图并落盘到系统缓存目录 `ava/screens/`，返回引用式图片块（ADR-016 D2）：
    /// base64 不进工具结果（消息流与 state 只留路径引用）；模型视图由
    /// `convert_to_llm` 还原 `local_path` 引用，请求视图再经 image_budget 投影。
    fn do_screenshot(screens_dir: &Path) -> Result<Value, String> {
        let (jpeg, width, height) = Self::capture_screen()?;
        let file_path = Self::write_screenshot_file(screens_dir, &jpeg)?;
        Ok(Self::image_ref_block(&file_path, width, height, None))
    }

    /// 窗口级截图（ADR-007）：按 `app_id`/`window_title` 定位窗口，仅截该窗口。
    ///
    /// 小窗（任一维度低于 [`VISION_UPSCALE_MIN_WIDTH`]×[`VISION_UPSCALE_MIN_HEIGHT`]）
    /// 按 2x 放大后落盘送视觉（P2-3）；`width/height` 为模型视图（放大后）像素，
    /// `original_width/original_height` 为物理像素，坐标换算依据这两个尺寸显式
    /// 进行（ADR-016 D4 坐标契约）。
    fn do_window_screenshot(
        screens_dir: &Path,
        window_title: Option<&str>,
        app_id: Option<&str>,
    ) -> Result<Value, String> {
        let (frame, target) = crate::window_capture::capture_by_target(window_title, app_id)?;
        let original_width = frame.width;
        let original_height = frame.height;
        let buffer = screenshots::image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
            .ok_or("window capture: pixel buffer size mismatch")?;
        let upscaled = needs_vision_upscale(original_width, original_height);
        let (jpeg, view_width, view_height) = if upscaled {
            let scaled = screenshots::image::DynamicImage::ImageRgba8(buffer)
                .resize_exact(
                    original_width * VISION_UPSCALE_FACTOR,
                    original_height * VISION_UPSCALE_FACTOR,
                    screenshots::image::imageops::FilterType::Triangle,
                )
                .to_rgba8();
            (
                encode_jpeg_rgba(scaled)?,
                original_width * VISION_UPSCALE_FACTOR,
                original_height * VISION_UPSCALE_FACTOR,
            )
        } else {
            (encode_jpeg_rgba(buffer)?, original_width, original_height)
        };
        let file_path = Self::write_screenshot_file(screens_dir, &jpeg)?;
        let mut block = Self::image_ref_block(&file_path, view_width, view_height, Some(target));
        if upscaled {
            block["original_width"] = json!(original_width);
            block["original_height"] = json!(original_height);
        }
        Ok(block)
    }

    /// 引用式图片块收口（ADR-016 D2）：不携带 base64——模型视图由
    /// `convert_to_llm` 还原 `local_path` 引用并经请求视图投影，UI 经
    /// `/v1/files/base64` 读取 local_path 渲染。
    fn image_ref_block(file_path: &Path, width: u32, height: u32, window: Option<String>) -> Value {
        let mut block = json!({
            "type": "image",
            "local_path": file_path.to_string_lossy(),
            "width": width,
            "height": height,
            "media_type": "image/jpeg",
        });
        if let Some(window) = window {
            block["window"] = json!(window);
        }
        block
    }

    /// 把 JPEG 字节按时间戳落盘到 `screens_dir`，返回文件路径。
    fn write_screenshot_file(screens_dir: &Path, jpeg: &[u8]) -> Result<PathBuf, String> {
        std::fs::create_dir_all(screens_dir)
            .map_err(|e| format!("Failed to create screens directory: {e}"))?;
        let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let file_path = screens_dir.join(format!("screenshot_{timestamp}.jpg"));
        std::fs::write(&file_path, jpeg)
            .map_err(|e| format!("Failed to save screenshot: {e}"))?;
        Ok(file_path)
    }

    /// 若参数携带 `coordinate`，移动鼠标到该绝对坐标。
    fn move_if_present(enigo: &mut Enigo, args: &Value) -> Result<(), String> {
        if let Some(coords) = args["coordinate"].as_array() {
            let x = coords[0].as_f64().ok_or("invalid x coordinate")?;
            let y = coords[1].as_f64().ok_or("invalid y coordinate")?;
            enigo
                .move_mouse(x.round() as i32, y.round() as i32, Coordinate::Abs)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// 按键字符串 → enigo `Key`（单键，不含修饰键组合）。
    ///
    /// 覆盖字母、数字、功能键、编辑键与数字键盘键；未知键名返回带可用清单的错误，
    /// 引导模型改用正确写法（ADR-009 D4/D6）。
    fn parse_key(key_str: &str) -> Result<Key, String> {
        let key = key_str.trim().to_lowercase();
        // 单字符：字母 / 数字 / 符号（符号按 enigo 的 Unicode 变体发送）。
        if key.chars().count() == 1 {
            let ch = key.chars().next().unwrap_or_default();
            if let Some(letter) = ascii_letter_key(ch) {
                return Ok(letter);
            }
            if let Some(digit) = ascii_digit_key(ch) {
                return Ok(digit);
            }
            return Ok(Key::Unicode(ch));
        }
        // 功能键 f1..f24。
        if let Some(rest) = key.strip_prefix('f') {
            if let Ok(n) = rest.parse::<u8>() {
                if let Some(function) = function_key(n) {
                    return Ok(function);
                }
            }
        }
        // 数字键盘 kp_0..kp_9。
        if let Some(rest) = key.strip_prefix("kp_") {
            if let Ok(n) = rest.parse::<u8>() {
                if let Some(keypad) = numpad_key(n) {
                    return Ok(keypad);
                }
            }
        }
        Ok(match key.as_str() {
            "enter" | "return" => Key::Return,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "space" => Key::Space,
            "escape" | "esc" => Key::Escape,
            "win" | "super" | "command" | "meta" | "windows" => Key::Meta,
            "control" | "ctrl" => Key::Control,
            "alt" | "option" => Key::Alt,
            "shift" => Key::Shift,
            "up" | "arrowup" => Key::UpArrow,
            "down" | "arrowdown" => Key::DownArrow,
            "left" | "arrowleft" => Key::LeftArrow,
            "right" | "arrowright" => Key::RightArrow,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
            "insert" => Key::Insert,
            "delete" | "forwarddelete" => Key::Delete,
            "capslock" => Key::CapsLock,
            #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
            "numlock" => Key::Numlock,
            #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
            "scrolllock" => Key::Scroll,
            #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
            "printscreen" => Key::PrintScr,
            _ => return Err(unsupported_key_message(key_str)),
        })
    }

    /// 解析 `key` + `modifiers` 为「修饰键列表 + 主键」（ADR-009 D1/D2）。
    ///
    /// 兼容 `"ctrl+a"` 字符串形式（按 `+` 拆分），但分离参数是首选写法——`+` 本身
    /// 是合法键，字符串解析必然歧义。
    pub(crate) fn parse_chord(key_str: &str, modifiers: Option<&Value>) -> Result<(Vec<Key>, Key), String> {
        let mut names: Vec<String> = modifiers
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| name.trim().to_lowercase())
                    .filter(|name| !name.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        // 兼容 `ctrl+a`：拆分后前面的段都是修饰键，最后一段是主键。
        let mut main = key_str.trim().to_string();
        if main.contains('+') {
            let mut parts: Vec<String> = main
                .split('+')
                .map(|part| part.trim().to_lowercase())
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() > 1 {
                main = parts.pop().unwrap_or_default();
                names.extend(parts);
            }
        }
        let mut parsed_modifiers = Vec::new();
        for name in &names {
            let modifier = match name.as_str() {
                "ctrl" | "control" => Key::Control,
                "shift" => Key::Shift,
                "alt" | "option" => Key::Alt,
                "win" | "super" | "command" | "meta" | "windows" => Key::Meta,
                "fn" => {
                    return Err(
                        "UNSUPPORTED: Fn is handled by keyboard firmware, not the Windows input layer"
                            .to_string(),
                    )
                }
                other => return Err(format!("Unknown key modifier: {other}")),
            };
            if !parsed_modifiers.contains(&modifier) {
                parsed_modifiers.push(modifier);
            }
        }
        // 系统级快捷键拒绝（ADR-009 D5）：这些组合会逃出目标应用作用域。
        let main_lower = main.to_lowercase();
        let has = |want: Key| parsed_modifiers.contains(&want);
        let system_shortcut = has(Key::Meta)
            || main_lower == "printscreen"
            || (has(Key::Alt) && matches!(main_lower.as_str(), "tab" | "escape" | "esc"))
            || (has(Key::Control) && matches!(main_lower.as_str(), "escape" | "esc"))
            || (has(Key::Control) && has(Key::Alt) && main_lower == "delete");
        if system_shortcut {
            return Err(
                "UNSUPPORTED: this shortcut acts on the system rather than the selected application"
                    .to_string(),
            );
        }
        let main_key = Self::parse_key(&main)?;
        Ok((parsed_modifiers, main_key))
    }

    /// 按「修饰键正序按下 → 主键点击 → 修饰键逆序释放」执行组合键（ADR-009 D2/D3）。
    ///
    /// 释放放在错误路径上，保证主键失败时也不残留按下的修饰键（避免「Ctrl 卡住」）。
    fn press_chord(enigo: &mut Enigo, modifiers: &[Key], main: Key) -> Result<(), String> {
        let mut pressed: Vec<Key> = Vec::new();
        let result = (|| -> Result<(), String> {
            for modifier in modifiers {
                enigo
                    .key(*modifier, Direction::Press)
                    .map_err(|e| e.to_string())?;
                pressed.push(*modifier);
            }
            enigo.key(main, Direction::Click).map_err(|e| e.to_string())
        })();
        // 逆序释放已按下的修饰键（无论主键成功与否）。
        for modifier in pressed.iter().rev() {
            let _ = enigo.key(*modifier, Direction::Release);
        }
        result
    }

    /// 工具结果收口（统一 ToolResult 规范的最小落地）：
    /// - 媒体结果（引用式图片块，ADR-016 D2）**顶层直出** —— 引擎据此提取
    ///   多模态输入（`convert_to_llm` 还原 `local_path`）、前端 detectMedia 经
    ///   `/v1/files/base64` 渲染；若包进 `{ok, data}` 信封，图片块沦为嵌套字段，
    ///   前端无法渲染。
    /// - 其余动作结果保留 `{ok, data}` 信封（历史形态，待 ToolResult 迁移统一收敛）。
    fn finalize_result(result: Value) -> Value {
        if result.get("type").and_then(Value::as_str) == Some("image") {
            result
        } else {
            json!({ "ok": true, "data": result })
        }
    }
}

/// 字母 → enigo `Key`（仅 ASCII 小写）。
///
/// 用跨平台 `Key::Unicode(c)` 承载（enigo 0.6 无 `Layout` 变体，字母/数字的
/// Windows 专属 `Key::A..Z`/`Num0..9` 变体不参与解析）：Windows 侧 enigo 经
/// `VkKeyScanExW` 映射 VK 码、后台路径经 `vk_of_key` 直映；macOS 侧经
/// `named_key` 映射 Carbon keycode。
fn ascii_letter_key(ch: char) -> Option<Key> {
    ch.is_ascii_lowercase().then_some(Key::Unicode(ch))
}

/// 数字 → enigo `Key`（主键盘区 0-9，同用跨平台 `Key::Unicode`）。
fn ascii_digit_key(ch: char) -> Option<Key> {
    ch.is_ascii_digit().then_some(Key::Unicode(ch))
}

/// 功能键序号 → enigo `Key`（1..=24）。
fn function_key(n: u8) -> Option<Key> {
    Some(match n {
        1 => Key::F1,
        2 => Key::F2,
        3 => Key::F3,
        4 => Key::F4,
        5 => Key::F5,
        6 => Key::F6,
        7 => Key::F7,
        8 => Key::F8,
        9 => Key::F9,
        10 => Key::F10,
        11 => Key::F11,
        12 => Key::F12,
        13 => Key::F13,
        14 => Key::F14,
        15 => Key::F15,
        16 => Key::F16,
        17 => Key::F17,
        18 => Key::F18,
        19 => Key::F19,
        20 => Key::F20,
        #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
        21 => Key::F21,
        #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
        22 => Key::F22,
        #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
        23 => Key::F23,
        #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
        24 => Key::F24,
        _ => return None,
    })
}

/// 数字键盘序号 → enigo `Key`（0..=9）。
fn numpad_key(n: u8) -> Option<Key> {
    Some(match n {
        0 => Key::Numpad0,
        1 => Key::Numpad1,
        2 => Key::Numpad2,
        3 => Key::Numpad3,
        4 => Key::Numpad4,
        5 => Key::Numpad5,
        6 => Key::Numpad6,
        7 => Key::Numpad7,
        8 => Key::Numpad8,
        9 => Key::Numpad9,
        _ => return None,
    })
}

/// 未知键名的错误文案：给出可用键清单与组合写法（ADR-009 D6）。
fn unsupported_key_message(key_str: &str) -> String {
    format!(
        "Unsupported key: '{key_str}'. Supported: a-z, 0-9, f1-f24, kp_0-kp_9, \
         enter/return/backspace/tab/space/escape/up/down/left/right/home/end/pageup/pagedown/\
         insert/delete/capslock/numlock/scrolllock/printscreen, and single symbols. \
         For shortcuts pass key='a' with modifiers=['ctrl'] (or key='ctrl+a')."
    )
}

impl AgentTool for ComputerTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "computer".into(),
            description: Some(
                "Control the computer's mouse and keyboard, and take screenshots. This tool \
                 follows the Anthropic computer use beta specification."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["key", "type", "mouse_move", "left_click", "left_click_drag", "right_click", "middle_click", "double_click", "screenshot", "cursor_position", "scroll", "wait"],
                        "description": "The action to perform."
                    },
                    "text": { "type": "string", "description": "The text to type (for 'type' action)." },
                    "coordinate": {
                        "type": "array", "items": { "type": "integer" },
                        "minItems": 2, "maxItems": 2,
                        "description": "The [x, y] coordinates (for mouse actions)."
                    },
                    "key": { "type": "string", "description": "The main key to press (for 'key' action), e.g. 'a', 'enter', 'f5'. Combine with 'modifiers' for shortcuts." },
                    "modifiers": {
                        "type": "array", "items": { "type": "string" },
                        "description": "Modifier keys held around the main key (for 'key' action): 'ctrl', 'shift', 'alt', 'win'. Example: key='a' with modifiers=['ctrl'] presses Ctrl+A."
                    },
                    "direction": {
                        "type": "string", "enum": ["up", "down", "left", "right"],
                        "description": "The direction to scroll (for 'scroll' action)."
                    },
                    "amount": { "type": "integer", "description": "The amount to scroll (for 'scroll' action)." },
                    "ms": { "type": "integer", "description": "The milliseconds to wait (for 'wait' action)." },
                    "window_title": {
                        "type": "string",
                        "description": "Optional target window: for 'screenshot' capture just this window (case-insensitive title substring); for key/mouse actions send the input in the background to this window (no focus stealing, coordinates are physical pixels relative to this window's screenshot)."
                    },
                    "app_id": {
                        "type": "string",
                        "description": "Optional target window: for 'screenshot' capture that app's window (stable app id from ListApps); for key/mouse actions send the input in the background to that app's window. Takes precedence over 'window_title'."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "computer".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let screens_dir = self.screens_dir.clone();
        let system_input_allowed = self.system_input_gate.as_ref().is_none_or(|gate| gate());
        let input_gap = self.input_gap.clone();
        let consent_gate = self.consent_gate.clone();
        let access_hook = self.access_hook.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = Self::run_action(
                &arguments,
                &screens_dir,
                system_input_allowed,
                input_gap.as_ref(),
                consent_gate.as_ref(),
                access_hook.as_ref(),
            )
            .await
            .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ComputerTool {
    /// 键鼠类 action 在系统输入关闭时返回结构化错误（指引改用 `UiAction` 语义通道）。
    fn system_input_denied(action: &str) -> String {
        format!(
            "SYSTEM_INPUT_DISABLED: action '{action}' injects real mouse/keyboard input, which is \
             disabled in settings (system_input_enabled=false). Use UiSnapshot + UiAction (semantic \
             accessibility path, no focus stealing) instead, or ask the user to enable system input."
        )
    }

    /// 执行动作（错误保持 String，由原生 [`AgentTool::execute`] 统一归一
    /// [`ToolFailure`]；媒体块语义见 [`Self::finalize_result`]）。
    async fn run_action(
        arguments: &Value,
        screens_dir: &Path,
        system_input_allowed: bool,
        input_gap: Option<&InputGap>,
        consent_gate: Option<&AppConsentGate>,
        access_hook: Option<&WindowAccessHook>,
    ) -> Result<Value, String> {
        let action = arguments["action"]
            .as_str()
            .ok_or("computer: 'action' is required")?;

        // 后台输入路由（ADR-008 D1）：键鼠 action 携带 app_id/window_title 时走
        // 窗口定向投递——不受 system_input_enabled 门控，也不做全局 input-gap
        // 等待（窗口级让路在后台路由内完成，D5）。缺省参数走下方系统路径，行为不变。
        let has_window_target = arguments.get("window_title").and_then(Value::as_str).is_some()
            || arguments.get("app_id").and_then(Value::as_str).is_some();
        if has_window_target && crate::background_input::backgroundable(action) {
            let dispatched = crate::background_input::dispatch(
                action,
                arguments,
                consent_gate,
                input_gap.map(InputGap::idle_probe),
            )
            .await;
            // 命中窗口即上报访问（ADR-008 D7 / ADR-015 D4）：预览订阅跟随真实
            // 操作开启/续期；deny 短路与投递失败不开启。
            if dispatched.is_ok() {
                if let Some(hook) = access_hook {
                    hook(&window_access_from_args(arguments));
                }
            }
            return dispatched;
        }

        if !system_input_allowed && SYSTEM_INPUT_ACTIONS.contains(&action) {
            return Err(Self::system_input_denied(action));
        }

        // 用户共存（ADR-006）：系统键鼠注入前等用户输入静默，持续活跃则返回
        // USER_ACTIVE 交回模型决策；screenshot / wait 不等待。
        if SYSTEM_INPUT_ACTIONS.contains(&action) {
            if let Some(gap) = input_gap {
                gap.wait_for_quiet().await?;
            }
        }

        let result = match action {
            "screenshot" => {
                let window_title = arguments["window_title"].as_str();
                let app_id = arguments["app_id"].as_str();
                if window_title.is_some() || app_id.is_some() {
                    let result = Self::do_window_screenshot(screens_dir, window_title, app_id)?;
                    // 窗口级截图成功即上报访问（ADR-015 D4），与后台路由同源。
                    if let Some(hook) = access_hook {
                        hook(&window_access_from_args(arguments));
                    }
                    result
                } else {
                    Self::do_screenshot(screens_dir)?
                }
            }
            "wait" => {
                let ms = arguments["ms"].as_u64().ok_or("computer: 'ms' is required for wait")?;
                tokio::time::sleep(tokio::time::Duration::from_millis(ms)).await;
                json!({ "message": format!("Waited for {ms}ms") })
            }
            _ => {
                let mut enigo = Enigo::new(&enigo_settings())
                    .map_err(|e| format!("Failed to initialize Enigo: {e}"))?;
                match action {
                    "mouse_move" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        json!({ "message": "Mouse moved successfully" })
                    }
                    "left_click" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        enigo.button(Button::Left, Direction::Click).map_err(|e| e.to_string())?;
                        json!({ "message": "Left click performed" })
                    }
                    "double_click" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        enigo.button(Button::Left, Direction::Click).map_err(|e| e.to_string())?;
                        enigo.button(Button::Left, Direction::Click).map_err(|e| e.to_string())?;
                        json!({ "message": "Double click performed" })
                    }
                    "right_click" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        enigo.button(Button::Right, Direction::Click).map_err(|e| e.to_string())?;
                        json!({ "message": "Right click performed" })
                    }
                    "middle_click" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        enigo.button(Button::Middle, Direction::Click).map_err(|e| e.to_string())?;
                        json!({ "message": "Middle click performed" })
                    }
                    "left_click_drag" => {
                        let coords = arguments["coordinate"]
                            .as_array()
                            .ok_or("computer: 'coordinate' is required for left_click_drag")?;
                        let x = coords[0].as_f64().ok_or("invalid x coordinate")?;
                        let y = coords[1].as_f64().ok_or("invalid y coordinate")?;
                        enigo.button(Button::Left, Direction::Press).map_err(|e| e.to_string())?;
                        enigo
                            .move_mouse(x.round() as i32, y.round() as i32, Coordinate::Abs)
                            .map_err(|e| e.to_string())?;
                        enigo.button(Button::Left, Direction::Release).map_err(|e| e.to_string())?;
                        json!({ "message": "Left click drag performed" })
                    }
                    "scroll" => {
                        Self::move_if_present(&mut enigo, arguments)?;
                        let direction = arguments["direction"]
                            .as_str()
                            .ok_or("computer: 'direction' is required for scroll")?;
                        let amount = arguments["amount"].as_i64().unwrap_or(1) as i32;
                        match direction {
                            "up" => enigo.scroll(amount, Axis::Vertical),
                            "down" => enigo.scroll(-amount, Axis::Vertical),
                            "left" => enigo.scroll(-amount, Axis::Horizontal),
                            "right" => enigo.scroll(amount, Axis::Horizontal),
                            _ => return Err(format!("Unsupported scroll direction: {direction}")),
                        }
                        .map_err(|e| e.to_string())?;
                        json!({ "message": "Scroll performed" })
                    }
                    "cursor_position" => {
                        let pos = enigo.location().map_err(|e| e.to_string())?;
                        json!({ "coordinate": [pos.0, pos.1] })
                    }
                    "type" => {
                        let text = arguments["text"]
                            .as_str()
                            .ok_or("computer: 'text' is required for type")?;
                        enigo.text(text).map_err(|e| e.to_string())?;
                        json!({ "message": format!("Typed text: {text}") })
                    }
                    "key" => {
                        let key_str = arguments["key"]
                            .as_str()
                            .ok_or("computer: 'key' is required for key action")?;
                        let (modifiers, main) =
                            Self::parse_chord(key_str, arguments.get("modifiers"))?;
                        Self::press_chord(&mut enigo, &modifiers, main)?;
                        let label = if modifiers.is_empty() {
                            key_str.to_string()
                        } else {
                            format!("{key_str} (with {} modifier(s))", modifiers.len())
                        };
                        json!({ "message": format!("Key pressed: {label}") })
                    }
                    _ => return Err(format!("Action {action} not implemented yet")),
                }
            }
        };

        Ok(Self::finalize_result(result))
    }
}

#[cfg(test)]
#[path = "computer_tool_tests.rs"]
mod tests;
