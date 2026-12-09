//! `computer` 原子工具：屏幕截图 + 键鼠控制。
//!
//! 对齐 Anthropic computer use beta 规范，基于 `enigo`（键鼠模拟）与 `screenshots`（屏幕捕获）。
//! 高风险：直接操作系统桌面，`requires_approval` 置真，交由 ava 权限引擎审批。

use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose, Engine as _};
use chrono::Local;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use futures_util::future::BoxFuture;
use screenshots::Screen;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;

use crate::native_result;

/// `computer` 原子工具。
///
/// 持有截图落盘目录（系统缓存目录下的 `ava/screens/`，避免污染工作空间）。
pub struct ComputerTool {
    screens_dir: PathBuf,
}

impl ComputerTool {
    pub fn new(screens_dir: PathBuf) -> Self {
        Self { screens_dir }
    }

    /// 截取主屏幕，返回 `(base64 jpeg, width, height)`。
    fn capture_screen() -> Result<(String, u32, u32), String> {
        let screens = Screen::all().map_err(|e| e.to_string())?;
        let screen = screens.first().ok_or("No screens found")?;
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

        Ok((general_purpose::STANDARD.encode(buffer), width, height))
    }

    /// 截图并落盘到系统缓存目录 `ava/screens/`，返回结构化结果。
    fn do_screenshot(screens_dir: &Path) -> Result<Value, String> {
        let (base64_image, width, height) = Self::capture_screen()?;
        std::fs::create_dir_all(screens_dir)
            .map_err(|e| format!("Failed to create screens directory: {e}"))?;

        let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let file_path = screens_dir.join(format!("screenshot_{timestamp}.jpg"));
        let image_data = general_purpose::STANDARD
            .decode(&base64_image)
            .map_err(|e| format!("Failed to decode base64 image: {e}"))?;
        std::fs::write(&file_path, image_data)
            .map_err(|e| format!("Failed to save screenshot: {e}"))?;

        Ok(json!({
            "type": "image",
            "source": { "type": "base64", "media_type": "image/jpeg", "data": base64_image },
            "width": width,
            "height": height,
            "saved_to": file_path.to_string_lossy()
        }))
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

    /// 按键字符串 → enigo `Key`。
    fn parse_key(key_str: &str) -> Result<Key, String> {
        Ok(match key_str.to_lowercase().as_str() {
            "enter" | "return" => Key::Return,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "space" => Key::Space,
            "escape" | "esc" => Key::Escape,
            "win" | "super" | "command" | "meta" | "windows" => Key::Meta,
            "control" | "ctrl" => Key::Control,
            "alt" => Key::Alt,
            "shift" => Key::Shift,
            "up" => Key::UpArrow,
            "down" => Key::DownArrow,
            "left" => Key::LeftArrow,
            "right" => Key::RightArrow,
            _ => return Err(format!("Unsupported key: {key_str}")),
        })
    }
    /// 工具结果收口（统一 ToolResult 规范的最小落地）：
    /// - 媒体结果（标准图片块）**顶层直出** —— 引擎据此提取多模态输入、
    ///   前端 detectMedia 内联渲染图片；若包进 `{ok, data}` 信封，图片块沦为
    ///   嵌套字段，base64 会以文本进入模型上下文且前端无法渲染。
    /// - 其余动作结果保留 `{ok, data}` 信封（历史形态，待 ToolResult 迁移统一收敛）。
    fn finalize_result(result: Value) -> Value {
        if result.get("type").and_then(Value::as_str) == Some("image") {
            result
        } else {
            json!({ "ok": true, "data": result })
        }
    }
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
                    "key": { "type": "string", "description": "The key to press (for 'key' action)." },
                    "direction": {
                        "type": "string", "enum": ["up", "down", "left", "right"],
                        "description": "The direction to scroll (for 'scroll' action)."
                    },
                    "amount": { "type": "integer", "description": "The amount to scroll (for 'scroll' action)." },
                    "ms": { "type": "integer", "description": "The milliseconds to wait (for 'wait' action)." }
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
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = Self::run_action(&arguments, &screens_dir)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ComputerTool {
    /// 执行动作（错误保持 String，由原生 [`AgentTool::execute`] 统一归一
    /// [`ToolFailure`]；媒体块语义见 [`Self::finalize_result`]）。
    async fn run_action(arguments: &Value, screens_dir: &Path) -> Result<Value, String> {
        let action = arguments["action"]
            .as_str()
            .ok_or("computer: 'action' is required")?;

        let result = match action {
            "screenshot" => Self::do_screenshot(screens_dir)?,
            "wait" => {
                let ms = arguments["ms"].as_u64().ok_or("computer: 'ms' is required for wait")?;
                tokio::time::sleep(tokio::time::Duration::from_millis(ms)).await;
                json!({ "message": format!("Waited for {ms}ms") })
            }
            _ => {
                let mut enigo = Enigo::new(&Settings::default())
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
                        let key = Self::parse_key(key_str)?;
                        enigo.key(key, Direction::Click).map_err(|e| e.to_string())?;
                        json!({ "message": format!("Key pressed: {key_str}") })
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
