//! macOS 后台输入事件序列（ADR-008 M5）：CGEvent 构造纯逻辑 + 定向投递。
//!
//! 与 Windows 侧 [`crate::background_protocol`] 同职责分层：本模块把语义动作
//! 展开成 [`EventSpec`] 序列（纯数据，跨平台可测），`imp` 子模块（仅 macOS）
//! 负责构造 CGEvent 并 `CGEventPostToPid` 定向投递到目标进程——不占系统输入
//! 队列、不抢焦点、不移动真实光标，且不进 HID 流（不污染 idle 探测）。
//!
//! 契约要点（对齐 dsh 参考实现）：
//! - keycode 表为 US 布局硬编码（Carbon `kVK_*`）；`type` 文本注入走
//!   keycode 0 + `CGEventKeyboardSetUnicodeString`，与物理布局无关；
//! - 事件序列：修饰键正序 down（flags 累积）→ main down（flags | main_flag）
//!   → main up（flags 回退，不含 main_flag）→ 修饰键逆序 up（flags 递减）；
//! - 双击用 `kCGMouseEventClickState` 表达配对（第二对 down/up 置 2），且第二对
//!   不带 moved，避免打断系统双击判定；
//! - 事件间隔 8ms（文本 2ms），对齐真实输入节奏。
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use enigo::Key;

/// `kCGEventFlagMaskControl`。
pub(crate) const FLAG_CONTROL: u64 = 0x0004_0000;
/// `kCGEventFlagMaskShift`。
pub(crate) const FLAG_SHIFT: u64 = 0x0002_0000;
/// `kCGEventFlagMaskAlternate`（Option）。
pub(crate) const FLAG_ALT: u64 = 0x0008_0000;
/// `kCGEventFlagMaskCommand`。
pub(crate) const FLAG_META: u64 = 0x0010_0000;

/// `kVK_Command`。
const KEYCODE_COMMAND: u16 = 55;
/// `kVK_Shift`。
const KEYCODE_SHIFT: u16 = 56;
/// `kVK_Option`。
const KEYCODE_OPTION: u16 = 58;
/// `kVK_Control`。
const KEYCODE_CONTROL: u16 = 59;
/// `kVK_Return`。
const KEYCODE_RETURN: u16 = 36;
/// `kVK_Tab`。
const KEYCODE_TAB: u16 = 48;

/// `kCGEventLeftMouseDown` 等鼠标事件类型。
const CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const CG_EVENT_MOUSE_MOVED: u32 = 5;
const CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const CG_EVENT_OTHER_MOUSE_UP: u32 = 26;

/// `kCGMouseButtonLeft` / `Right` / `Center`。
const CG_MOUSE_BUTTON_LEFT: u32 = 0;
const CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const CG_MOUSE_BUTTON_CENTER: u32 = 2;

/// `kCGMouseEventClickState` 字段号（单击 1 / 双击第二对 2）。
const CG_MOUSE_EVENT_CLICK_STATE_FIELD: u32 = 1;

/// 键鼠事件间隔（对齐 dsh：8ms）。
pub(crate) const EVENT_GAP_MS: u64 = 8;
/// 文本逐字符事件间隔（长文本下控制总耗时）。
pub(crate) const TEXT_GAP_MS: u64 = 2;

/// 一个具名键的物理键位与修饰标志（US 布局）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeySpec {
    pub keycode: u16,
    pub flag: u64,
}

/// 一条待投递的 CGEvent（纯数据；构造与投递解耦，序列可跨平台单测）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EventSpec {
    /// 物理键事件（keycode + 修饰标志）。
    Key {
        keycode: u16,
        key_down: bool,
        flags: u64,
    },
    /// Unicode 文本键事件（keycode 恒 0，字符载荷经 SetUnicodeString 注入）。
    Unicode {
        keycode: u16,
        key_down: bool,
        flags: u64,
        utf16: Vec<u16>,
    },
    /// 鼠标事件（全局逻辑点坐标）。
    Mouse {
        mouse_type: u32,
        button: u32,
        click_state: i64,
        point: [f64; 2],
    },
    /// 滚轮事件（wheel1 纵向 / wheel2 横向，单位行）。
    Scroll {
        wheel1: i32,
        wheel2: i32,
        point: [f64; 2],
    },
}

/// 后台鼠标动作的目标按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    /// (down 事件类型, up 事件类型, `CGMouseButton` 编码)。
    fn codes(self) -> (u32, u32, u32) {
        match self {
            MouseButton::Left => (
                CG_EVENT_LEFT_MOUSE_DOWN,
                CG_EVENT_LEFT_MOUSE_UP,
                CG_MOUSE_BUTTON_LEFT,
            ),
            MouseButton::Right => (
                CG_EVENT_RIGHT_MOUSE_DOWN,
                CG_EVENT_RIGHT_MOUSE_UP,
                CG_MOUSE_BUTTON_RIGHT,
            ),
            MouseButton::Middle => (
                CG_EVENT_OTHER_MOUSE_DOWN,
                CG_EVENT_OTHER_MOUSE_UP,
                CG_MOUSE_BUTTON_CENTER,
            ),
        }
    }
}

/// 无标志的普通键位。
const fn plain(keycode: u16) -> KeySpec {
    KeySpec { keycode, flag: 0 }
}

/// enigo 具名键 → Carbon keycode（US 布局）；无物理键位（Insert/PrintScr/
/// Scroll/F21–F24、Unicode 字符等）返回 `None`，由调用方走 Unicode 路径或报错。
pub(crate) fn named_key(key: Key) -> Option<KeySpec> {
    let spec = match key {
        // 修饰键：keycode 与对应 flag 一起给出。
        Key::Meta => KeySpec { keycode: KEYCODE_COMMAND, flag: FLAG_META },
        Key::Shift => KeySpec { keycode: KEYCODE_SHIFT, flag: FLAG_SHIFT },
        Key::Alt => KeySpec { keycode: KEYCODE_OPTION, flag: FLAG_ALT },
        Key::Control => KeySpec { keycode: KEYCODE_CONTROL, flag: FLAG_CONTROL },
        // 控制与导航键。
        Key::Return => plain(KEYCODE_RETURN),
        Key::Tab => plain(KEYCODE_TAB),
        Key::Space => plain(49),
        Key::Backspace => plain(51),
        Key::Escape => plain(53),
        Key::CapsLock => plain(57),
        Key::Home => plain(115),
        Key::PageUp => plain(116),
        Key::Delete => plain(117), // forward delete（与 Windows VK_DELETE 对齐）
        Key::End => plain(119),
        Key::PageDown => plain(121),
        Key::LeftArrow => plain(123),
        Key::RightArrow => plain(124),
        Key::DownArrow => plain(125),
        Key::UpArrow => plain(126),
        Key::Numlock => plain(71), // keypad clear
        // 功能键（F21–F24 无 Carbon keycode → None）。
        Key::F1 => plain(122),
        Key::F2 => plain(120),
        Key::F3 => plain(99),
        Key::F4 => plain(118),
        Key::F5 => plain(96),
        Key::F6 => plain(97),
        Key::F7 => plain(98),
        Key::F8 => plain(100),
        Key::F9 => plain(101),
        Key::F10 => plain(109),
        Key::F11 => plain(103),
        Key::F12 => plain(111),
        Key::F13 => plain(105),
        Key::F14 => plain(107),
        Key::F15 => plain(113),
        Key::F16 => plain(106),
        Key::F17 => plain(64),
        Key::F18 => plain(79),
        Key::F19 => plain(80),
        Key::F20 => plain(90),
        // 小键盘数字。
        Key::Numpad0 => plain(82),
        Key::Numpad1 => plain(83),
        Key::Numpad2 => plain(84),
        Key::Numpad3 => plain(85),
        Key::Numpad4 => plain(86),
        Key::Numpad5 => plain(87),
        Key::Numpad6 => plain(88),
        Key::Numpad7 => plain(89),
        Key::Numpad8 => plain(91),
        Key::Numpad9 => plain(92),
        // 字母（US 布局物理位置）。
        Key::A => plain(0),
        Key::S => plain(1),
        Key::D => plain(2),
        Key::F => plain(3),
        Key::H => plain(4),
        Key::G => plain(5),
        Key::Z => plain(6),
        Key::X => plain(7),
        Key::C => plain(8),
        Key::V => plain(9),
        Key::B => plain(11),
        Key::Q => plain(12),
        Key::W => plain(13),
        Key::E => plain(14),
        Key::R => plain(15),
        Key::Y => plain(16),
        Key::T => plain(17),
        Key::Num1 => plain(18),
        Key::Num2 => plain(19),
        Key::Num3 => plain(20),
        Key::Num4 => plain(21),
        Key::Num6 => plain(22),
        Key::Num5 => plain(23),
        Key::Num9 => plain(25),
        Key::Num7 => plain(26),
        Key::Num8 => plain(28),
        Key::Num0 => plain(29),
        Key::O => plain(31),
        Key::U => plain(32),
        Key::I => plain(34),
        Key::P => plain(35),
        Key::L => plain(37),
        Key::J => plain(38),
        Key::K => plain(40),
        Key::N => plain(45),
        Key::M => plain(46),
        // Unicode 字符走 char_key/Unicode 路径；其余无 macOS 物理键位。
        _ => return None,
    };
    Some(spec)
}

/// US 布局 ASCII 字符 → (keycode, flags)；上档符号与大写带 `FLAG_SHIFT`。
/// 非 ASCII（如中文）返回 `None`——由 `type` 的 Unicode 注入路径覆盖。
pub(crate) fn char_key(ch: char) -> Option<(u16, u64)> {
    if ch.is_ascii_uppercase() {
        let (keycode, _) = char_key(ch.to_ascii_lowercase())?;
        return Some((keycode, FLAG_SHIFT));
    }
    let (keycode, flags) = match ch {
        'a' => (0, 0),
        'b' => (11, 0),
        'c' => (8, 0),
        'd' => (2, 0),
        'e' => (14, 0),
        'f' => (3, 0),
        'g' => (5, 0),
        'h' => (4, 0),
        'i' => (34, 0),
        'j' => (38, 0),
        'k' => (40, 0),
        'l' => (37, 0),
        'm' => (46, 0),
        'n' => (45, 0),
        'o' => (31, 0),
        'p' => (35, 0),
        'q' => (12, 0),
        'r' => (15, 0),
        's' => (1, 0),
        't' => (17, 0),
        'u' => (32, 0),
        'v' => (9, 0),
        'w' => (13, 0),
        'x' => (7, 0),
        'y' => (16, 0),
        'z' => (6, 0),
        '1' => (18, 0),
        '2' => (19, 0),
        '3' => (20, 0),
        '4' => (21, 0),
        '5' => (23, 0),
        '6' => (22, 0),
        '7' => (26, 0),
        '8' => (28, 0),
        '9' => (25, 0),
        '0' => (29, 0),
        ' ' => (49, 0),
        '-' => (27, 0),
        '=' => (24, 0),
        '[' => (33, 0),
        ']' => (30, 0),
        '\\' => (42, 0),
        ';' => (41, 0),
        '\'' => (39, 0),
        ',' => (43, 0),
        '.' => (47, 0),
        '/' => (44, 0),
        '`' => (50, 0),
        '!' => (18, FLAG_SHIFT),
        '@' => (19, FLAG_SHIFT),
        '#' => (20, FLAG_SHIFT),
        '$' => (21, FLAG_SHIFT),
        '%' => (23, FLAG_SHIFT),
        '^' => (22, FLAG_SHIFT),
        '&' => (26, FLAG_SHIFT),
        '*' => (28, FLAG_SHIFT),
        '(' => (25, FLAG_SHIFT),
        ')' => (29, FLAG_SHIFT),
        '_' => (27, FLAG_SHIFT),
        '+' => (24, FLAG_SHIFT),
        '{' => (33, FLAG_SHIFT),
        '}' => (30, FLAG_SHIFT),
        '|' => (42, FLAG_SHIFT),
        ':' => (41, FLAG_SHIFT),
        '"' => (39, FLAG_SHIFT),
        '<' => (43, FLAG_SHIFT),
        '>' => (47, FLAG_SHIFT),
        '?' => (44, FLAG_SHIFT),
        '~' => (50, FLAG_SHIFT),
        _ => return None,
    };
    Some((keycode, flags))
}

/// 字符 → UTF-16 码元序列（BMP 1 个，增补平面 2 个 surrogate）。
pub(crate) fn char_utf16(ch: char) -> Vec<u16> {
    let mut buffer = [0u16; 2];
    ch.encode_utf16(&mut buffer).to_vec()
}

/// 组合键事件序列：修饰正序 down（flags 累积）→ main down（含 main_flag）→
/// main up（不含 main_flag）→ 修饰逆序 up（flags 递减）。
pub(crate) fn key_sequence(
    modifiers: &[KeySpec],
    main_keycode: u16,
    main_flag: u64,
    main_utf16: Option<Vec<u16>>,
) -> Vec<EventSpec> {
    let mut events = Vec::with_capacity(modifiers.len() * 2 + 2);
    let mut flags = 0u64;
    for modifier in modifiers {
        flags |= modifier.flag;
        events.push(EventSpec::Key {
            keycode: modifier.keycode,
            key_down: true,
            flags,
        });
    }
    let down_flags = flags | main_flag;
    events.push(match main_utf16 {
        Some(utf16) => EventSpec::Unicode {
            keycode: main_keycode,
            key_down: true,
            flags: down_flags,
            utf16,
        },
        None => EventSpec::Key {
            keycode: main_keycode,
            key_down: true,
            flags: down_flags,
        },
    });
    events.push(EventSpec::Key {
        keycode: main_keycode,
        key_down: false,
        flags,
    });
    for modifier in modifiers.iter().rev() {
        flags &= !modifier.flag;
        events.push(EventSpec::Key {
            keycode: modifier.keycode,
            key_down: false,
            flags,
        });
    }
    events
}

/// `type` 文本 → 事件序列：`\r\n`/`\r`/`\n` → Return，`\t` → Tab，其余字符
/// 经 keycode 0 + Unicode 载荷注入（不依赖物理布局，任意语言文字可输）。
pub(crate) fn text_sequence(text: &str) -> Vec<EventSpec> {
    let mut events = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                events.extend(key_sequence(&[], KEYCODE_RETURN, 0, None));
            }
            '\n' => events.extend(key_sequence(&[], KEYCODE_RETURN, 0, None)),
            '\t' => events.extend(key_sequence(&[], KEYCODE_TAB, 0, None)),
            _ => events.extend(key_sequence(&[], 0, 0, Some(char_utf16(ch)))),
        }
    }
    events
}

/// 鼠标移动（一条 moved 事件，button 字段按 CGEvent 惯例为 left）。
pub(crate) fn move_sequence(point: [f64; 2]) -> Vec<EventSpec> {
    vec![EventSpec::Mouse {
        mouse_type: CG_EVENT_MOUSE_MOVED,
        button: CG_MOUSE_BUTTON_LEFT,
        click_state: 0,
        point,
    }]
}

/// 单击：hover moved → down → up（`click_state` 通常为 1，双击复用传 2）。
pub(crate) fn click_sequence(
    button: MouseButton,
    click_state: i64,
    point: [f64; 2],
) -> Vec<EventSpec> {
    let (down, up, code) = button.codes();
    let mut events = move_sequence(point);
    events.push(EventSpec::Mouse {
        mouse_type: down,
        button: code,
        click_state,
        point,
    });
    events.push(EventSpec::Mouse {
        mouse_type: up,
        button: code,
        click_state,
        point,
    });
    events
}

/// 双击：完整单击（clickState=1）+ 第二对 down/up（clickState=2，不带 moved，
/// 避免额外移动打断系统的双击配对判定）。
pub(crate) fn double_click_sequence(point: [f64; 2]) -> Vec<EventSpec> {
    let (down, up, code) = MouseButton::Left.codes();
    let mut events = click_sequence(MouseButton::Left, 1, point);
    events.push(EventSpec::Mouse {
        mouse_type: down,
        button: code,
        click_state: 2,
        point,
    });
    events.push(EventSpec::Mouse {
        mouse_type: up,
        button: code,
        click_state: 2,
        point,
    });
    events
}

/// 后台拖拽：LeftDown → LeftDragged → LeftUp，均在目标点。
/// 后台模式没有独立起点（系统光标不属于目标窗口）；真实拖拽由模型拆成
/// 两次点击或走系统输入路径（结果层携带说明，与 Windows 侧语义一致）。
pub(crate) fn drag_sequence(point: [f64; 2]) -> Vec<EventSpec> {
    vec![
        EventSpec::Mouse {
            mouse_type: CG_EVENT_LEFT_MOUSE_DOWN,
            button: CG_MOUSE_BUTTON_LEFT,
            click_state: 1,
            point,
        },
        EventSpec::Mouse {
            mouse_type: CG_EVENT_LEFT_MOUSE_DRAGGED,
            button: CG_MOUSE_BUTTON_LEFT,
            click_state: 1,
            point,
        },
        EventSpec::Mouse {
            mouse_type: CG_EVENT_LEFT_MOUSE_UP,
            button: CG_MOUSE_BUTTON_LEFT,
            click_state: 1,
            point,
        },
    ]
}

/// 滚轮：up=+amount、down=-amount（纵向 wheel1）；left=-amount、right=+amount
/// （横向 wheel2，符号对齐 Windows WM_MOUSEWHEEL/HWHEEL 语义）。
pub(crate) fn wheel_sequence(
    direction: &str,
    amount: i32,
    point: [f64; 2],
) -> Result<Vec<EventSpec>, String> {
    let (wheel1, wheel2) = match direction {
        "up" => (amount, 0),
        "down" => (-amount, 0),
        "left" => (0, -amount),
        "right" => (0, amount),
        other => {
            return Err(format!(
                "Unsupported scroll direction: {other} (expected up/down/left/right)"
            ));
        }
    };
    Ok(vec![EventSpec::Scroll { wheel1, wheel2, point }])
}

#[cfg(target_os = "macos")]
pub(crate) use imp::*;

#[cfg(target_os = "macos")]
mod imp {
    use core_foundation::base::{CFType, TCFType};

    use super::{EventSpec, CG_MOUSE_EVENT_CLICK_STATE_FIELD};
    use crate::ax_api::{
        self, CGPoint, CGEventSourceRef, CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
        CG_SCROLL_EVENT_UNIT_LINE,
    };

    /// 共享事件源（`kCGEventSourceStateCombinedSessionState`）。
    ///
    /// `CFTypeRef` 裸指针非 Send，以 `usize` 持有规避；创建失败存 0（null
    /// source 对 CGEvent 合法，表示无源）。进程级单例，随进程退出释放。
    fn event_source() -> CGEventSourceRef {
        use std::sync::OnceLock;
        static SOURCE: OnceLock<usize> = OnceLock::new();
        let raw = *SOURCE.get_or_init(|| {
            // SAFETY: 纯查询式创建；null 返回值合法（无源事件）。
            (unsafe { ax_api::CGEventSourceCreate(CG_EVENT_SOURCE_STATE_COMBINED_SESSION) })
                as usize
        });
        raw as CGEventSourceRef
    }

    /// 构造一条 CGEvent（Create-Rule +1 引用由 `CFType` 接管，Drop 自动释放）。
    fn build_event(spec: &EventSpec) -> Option<CFType> {
        // SAFETY: source 单例有效或 null（合法）；Unicode 载荷指针在调用期间
        // 指向存活的 Vec；返回的 CGEventRef 由 wrap_under_create_rule 接管。
        unsafe {
            let raw = match spec {
                EventSpec::Key { keycode, key_down, flags } => {
                    let raw = ax_api::CGEventCreateKeyboardEvent(
                        event_source(),
                        *keycode,
                        *key_down,
                    );
                    if raw.is_null() {
                        return None;
                    }
                    ax_api::CGEventSetFlags(raw, *flags);
                    raw
                }
                EventSpec::Unicode { keycode, key_down, flags, utf16 } => {
                    let raw = ax_api::CGEventCreateKeyboardEvent(
                        event_source(),
                        *keycode,
                        *key_down,
                    );
                    if raw.is_null() {
                        return None;
                    }
                    ax_api::CGEventSetFlags(raw, *flags);
                    ax_api::CGEventKeyboardSetUnicodeString(
                        raw,
                        utf16.len() as u64,
                        utf16.as_ptr(),
                    );
                    raw
                }
                EventSpec::Mouse { mouse_type, button, click_state, point } => {
                    let raw = ax_api::CGEventCreateMouseEvent(
                        event_source(),
                        *mouse_type,
                        CGPoint { x: point[0], y: point[1] },
                        *button,
                    );
                    if raw.is_null() {
                        return None;
                    }
                    ax_api::CGEventSetIntegerValueField(
                        raw,
                        CG_MOUSE_EVENT_CLICK_STATE_FIELD,
                        *click_state,
                    );
                    raw
                }
                EventSpec::Scroll { wheel1, wheel2, point } => {
                    let raw = ax_api::CGEventCreateScrollWheelEvent(
                        event_source(),
                        CG_SCROLL_EVENT_UNIT_LINE,
                        2,
                        *wheel1,
                        *wheel2,
                    );
                    if raw.is_null() {
                        return None;
                    }
                    ax_api::CGEventSetLocation(raw, CGPoint { x: point[0], y: point[1] });
                    raw
                }
            };
            Some(CFType::wrap_under_create_rule(raw))
        }
    }

    /// 顺序构造并 `CGEventPostToPid` 投递；每条间隔 `gap_ms`（末条后不等待）。
    pub(crate) fn post_specs(pid: i32, specs: &[EventSpec], gap_ms: u64) -> Result<(), String> {
        for (index, spec) in specs.iter().enumerate() {
            let event = build_event(spec).ok_or_else(|| {
                format!("failed to create CGEvent {index} of {} for pid {pid}", specs.len())
            })?;
            // SAFETY: event 持有有效 CGEventRef，本调用借用不接管引用。
            unsafe {
                ax_api::CGEventPostToPid(pid, event.as_CFTypeRef());
            }
            if gap_ms > 0 && index + 1 < specs.len() {
                std::thread::sleep(std::time::Duration::from_millis(gap_ms));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "ax_events_tests.rs"]
mod tests;
