//! 后台输入投递协议（纯逻辑，跨平台可测，ADR-008 D3）：Win32 消息序列构造与打包。
//!
//! 派发层（[`crate::background_input`]）负责窗口定位/预检/让路/客户区换算，
//! 本模块只负责「把一个语义动作展开成待 `PostMessage` 的消息序列」：
//!
//! - 鼠标：客户区坐标进 `lParam`（低 16 位 x，高 16 位 y），点击前补一条
//!   `WM_MOUSEMOVE` 便于目标处理 hover 状态；滚轮增量进 `wParam` 高 16 位、
//!   `lParam` 用屏幕坐标（对齐真实输入语义）；
//! - 键盘：修饰键 `WM_KEYDOWN` 正序按下 → 主键 `WM_KEYDOWN`/`WM_CHAR`/`WM_KEYUP`
//!   → 修饰键 `WM_KEYUP` 逆序释放（序列化契约与 ADR-010 一致）；
//! - `WM_CHAR` 载荷模拟真实输入生成规则：Ctrl → 控制字符，Shift → 大写。
//!
//! 消息常量为 Win32 头文件的字面值（`winuser.h`），本地声明以保持本模块
//! 跨平台可编译可测——数值由派发层传给 `PostMessageW`，不依赖 windows-sys。

/// `WM_MOUSEMOVE`。
pub(crate) const WM_MOUSEMOVE: u32 = 0x0200;
/// `WM_LBUTTONDOWN`。
pub(crate) const WM_LBUTTONDOWN: u32 = 0x0201;
/// `WM_LBUTTONUP`。
pub(crate) const WM_LBUTTONUP: u32 = 0x0202;
/// `WM_LBUTTONDBLCLK`。
pub(crate) const WM_LBUTTONDBLCLK: u32 = 0x0203;
/// `WM_RBUTTONDOWN`。
pub(crate) const WM_RBUTTONDOWN: u32 = 0x0204;
/// `WM_RBUTTONUP`。
pub(crate) const WM_RBUTTONUP: u32 = 0x0205;
/// `WM_MBUTTONDOWN`。
pub(crate) const WM_MBUTTONDOWN: u32 = 0x0207;
/// `WM_MBUTTONUP`。
pub(crate) const WM_MBUTTONUP: u32 = 0x0208;
/// `WM_KEYDOWN`。
pub(crate) const WM_KEYDOWN: u32 = 0x0100;
/// `WM_KEYUP`。
pub(crate) const WM_KEYUP: u32 = 0x0101;
/// `WM_CHAR`。
pub(crate) const WM_CHAR: u32 = 0x0102;
/// `WM_MOUSEWHEEL`。
pub(crate) const WM_MOUSEWHEEL: u32 = 0x020A;
/// `WM_MOUSEHWHEEL`。
pub(crate) const WM_MOUSEHWHEEL: u32 = 0x020E;

/// 滚轮一格的增量（`WHEEL_DELTA`）。
pub(crate) const WHEEL_DELTA: i32 = 120;
/// `wParam` 按键标志：左键按下（`MK_LBUTTON`）。
pub(crate) const MK_LBUTTON: usize = 0x0001;
/// `wParam` 按键标志：右键按下（`MK_RBUTTON`）。
pub(crate) const MK_RBUTTON: usize = 0x0002;
/// `wParam` 按键标志：中键按下（`MK_MBUTTON`）。
pub(crate) const MK_MBUTTON: usize = 0x0010;

/// 一条待投递的 Win32 消息（纯数据；派发层只负责 `PostMessage`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PostedMessage {
    pub message: u32,
    pub wparam: usize,
    pub lparam: isize,
}

/// 后台鼠标动作的目标按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    fn down_message(self) -> u32 {
        match self {
            MouseButton::Left => WM_LBUTTONDOWN,
            MouseButton::Right => WM_RBUTTONDOWN,
            MouseButton::Middle => WM_MBUTTONDOWN,
        }
    }

    fn up_message(self) -> u32 {
        match self {
            MouseButton::Left => WM_LBUTTONUP,
            MouseButton::Right => WM_RBUTTONUP,
            MouseButton::Middle => WM_MBUTTONUP,
        }
    }

    /// 按下期间随消息携带的 `wParam` 按键标志；抬起消息为 0。
    fn down_flag(self) -> usize {
        match self {
            MouseButton::Left => MK_LBUTTON,
            MouseButton::Right => MK_RBUTTON,
            MouseButton::Middle => MK_MBUTTON,
        }
    }
}

/// 客户区坐标打包进 `lParam`：低 16 位 x，高 16 位 y（`MAKELPARAM`）。
pub(crate) fn pack_lparam_client(x: i32, y: i32) -> isize {
    ((((y & 0xFFFF) as u32) << 16) | ((x & 0xFFFF) as u32)) as isize
}

/// 滚轮增量打包进 `wParam` 高 16 位（低 16 位无按键标志）。
pub(crate) fn pack_wheel_wparam(delta: i32) -> usize {
    ((delta as u32) << 16) as usize
}

/// 键盘消息 `lParam`：repeat=1、scancode、KEYUP 置 previous/transition 位。
///
/// 扩展键标志（bit 24）不设——多数目标按虚拟键处理，缺省语义由模型自验。
pub(crate) fn pack_key_lparam(scancode: u32, key_up: bool) -> isize {
    let mut packed: u32 = 1 | (scancode & 0xFF) << 16;
    if key_up {
        packed |= 0xC000_0000;
    }
    packed as isize
}

/// 鼠标移动（后台模式即一条 `WM_MOUSEMOVE`）。
pub(crate) fn move_sequence(client: (i32, i32)) -> Vec<PostedMessage> {
    vec![PostedMessage {
        message: WM_MOUSEMOVE,
        wparam: 0,
        lparam: pack_lparam_client(client.0, client.1),
    }]
}

/// 单击：hover 移动 → 按下 → 抬起。
pub(crate) fn click_sequence(button: MouseButton, client: (i32, i32)) -> Vec<PostedMessage> {
    let mut messages = move_sequence(client);
    messages.push(PostedMessage {
        message: button.down_message(),
        wparam: button.down_flag(),
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages.push(PostedMessage {
        message: button.up_message(),
        wparam: 0,
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages
}

/// 双击：单击两次的第二次按下以 `WM_LBUTTONDBLCLK` 表达（对齐真实输入语义，
/// 仅对 `CS_DBLCLKS` 窗口生效，dispatched ≠ 生效，模型截图自验）。
pub(crate) fn double_click_sequence(client: (i32, i32)) -> Vec<PostedMessage> {
    let mut messages = click_sequence(MouseButton::Left, client);
    messages.push(PostedMessage {
        message: WM_LBUTTONDBLCLK,
        wparam: MK_LBUTTON,
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages.push(PostedMessage {
        message: WM_LBUTTONUP,
        wparam: 0,
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages
}

/// 后台拖拽：按下 → 携带按键标志移动 → 抬起，均在目标点。
///
/// 后台模式没有独立起点（系统光标不属于目标窗口），序列等价于目标点上的
/// press-move-release；结果层携带说明，真实拖拽由模型拆成两次点击。
pub(crate) fn drag_sequence(client: (i32, i32)) -> Vec<PostedMessage> {
    let mut messages = vec![PostedMessage {
        message: WM_LBUTTONDOWN,
        wparam: MK_LBUTTON,
        lparam: pack_lparam_client(client.0, client.1),
    }];
    messages.push(PostedMessage {
        message: WM_MOUSEMOVE,
        wparam: MK_LBUTTON,
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages.push(PostedMessage {
        message: WM_LBUTTONUP,
        wparam: 0,
        lparam: pack_lparam_client(client.0, client.1),
    });
    messages
}

/// 滚轮：增量进 `wParam` 高 16 位，`lParam` 用客户点对应的屏幕坐标。
///
/// 方向语义与系统路径（enigo）一致：up/down 纵向、left/right 横向，up/right 为正增量。
pub(crate) fn wheel_sequence(
    direction: &str,
    amount: i32,
    screen: (i32, i32),
) -> Result<Vec<PostedMessage>, String> {
    let (message, delta) = match direction {
        "up" => (WM_MOUSEWHEEL, amount * WHEEL_DELTA),
        "down" => (WM_MOUSEWHEEL, -amount * WHEEL_DELTA),
        "left" => (WM_MOUSEHWHEEL, -amount * WHEEL_DELTA),
        "right" => (WM_MOUSEHWHEEL, amount * WHEEL_DELTA),
        other => return Err(format!("Unsupported scroll direction: {other}")),
    };
    Ok(vec![PostedMessage {
        message,
        wparam: pack_wheel_wparam(delta),
        lparam: pack_lparam_client(screen.0, screen.1),
    }])
}

/// 组合键序列：修饰键正序按下 → 主键按下/字符/抬起 → 修饰键逆序释放（ADR-010 契约）。
///
/// `main_char` 为 `WM_CHAR` 载荷（无字符语义的键如方向键传 `None`，跳过 `WM_CHAR`）。
pub(crate) fn key_sequence(
    modifiers: &[u8],
    main_vk: u8,
    main_scancode: u32,
    main_char: Option<char>,
) -> Vec<PostedMessage> {
    let mut messages = Vec::with_capacity(modifiers.len() * 2 + 4);
    // 修饰键正序按下（KEYUP 位为 0）。
    for vk in modifiers {
        messages.push(PostedMessage {
            message: WM_KEYDOWN,
            wparam: *vk as usize,
            lparam: pack_key_lparam(scancode_of_vk(*vk), false),
        });
    }
    messages.push(PostedMessage {
        message: WM_KEYDOWN,
        wparam: main_vk as usize,
        lparam: pack_key_lparam(main_scancode, false),
    });
    if let Some(ch) = main_char {
        messages.push(PostedMessage {
            message: WM_CHAR,
            wparam: ch as usize,
            lparam: 0,
        });
    }
    messages.push(PostedMessage {
        message: WM_KEYUP,
        wparam: main_vk as usize,
        lparam: pack_key_lparam(main_scancode, true),
    });
    // 修饰键逆序释放。
    for vk in modifiers.iter().rev() {
        messages.push(PostedMessage {
            message: WM_KEYUP,
            wparam: *vk as usize,
            lparam: pack_key_lparam(scancode_of_vk(*vk), true),
        });
    }
    messages
}

/// 自由文本序列：逐字符只投 `WM_CHAR`（UTF-16 代理对逐 code unit 投递）。
///
/// **不得补发 `WM_KEYDOWN`/`WM_KEYUP`**：目标线程的消息循环在
/// `GetMessage` → `TranslateMessage` 阶段会把投递来的 `WM_KEYDOWN` 再翻译成
/// 一条 `WM_CHAR`，与手工投递的 `WM_CHAR` 叠加后每个字符会被插入两次。
/// 编辑控件只按字符接收，字符语义由 `WM_CHAR` 完整表达，按键态无附加信息。
pub(crate) fn text_sequence(text: &str) -> Vec<PostedMessage> {
    let mut messages = Vec::new();
    for ch in text.chars() {
        // UTF-16 code unit 逐个投递（手写编码：`char::encode_utf16` 需要借用
        // 出参切片，纯逻辑层不引入可变状态；代理对拆高低位两个单元）。
        let code = ch as u32;
        if code < 0x10000 {
            messages.push(PostedMessage {
                message: WM_CHAR,
                wparam: code as u16 as usize,
                lparam: 0,
            });
        } else {
            let offset = code - 0x10000;
            let high = (0xD800 + (offset >> 10)) as u16;
            let low = (0xDC00 + (offset & 0x3FF)) as u16;
            for unit in [high, low] {
                messages.push(PostedMessage {
                    message: WM_CHAR,
                    wparam: unit as usize,
                    lparam: 0,
                });
            }
        }
    }
    messages
}

/// 虚拟键 → 扫描码（无键盘布局依赖的保守近似）。
///
/// `MapVirtualKeyW` 需要活动布局，纯逻辑层无法调用；这里对常用键给静态映射，
/// 其余返回 0（目标按虚拟键处理）。真实扫描码查询在派发层叠加。
pub(crate) fn scancode_of_vk(vk: u8) -> u32 {
    match vk {
        0x08 => 0x0E, // Backspace
        0x09 => 0x0F, // Tab
        0x0D => 0x1C, // Enter
        0x10 => 0x2A, // Shift
        0x11 => 0x1D, // Ctrl
        0x12 => 0x38, // Alt
        0x1B => 0x01, // Esc
        0x20 => 0x39, // Space
        0x21 => 0xE0_49, // PageUp
        0x22 => 0xE0_51, // PageDown
        0x23 => 0xE0_4F, // End
        0x24 => 0xE0_47, // Home
        0x25 => 0xE0_4B, // Left
        0x26 => 0xE0_48, // Up
        0x27 => 0xE0_4D, // Right
        0x28 => 0xE0_50, // Down
        0x2D => 0xE0_52, // Insert
        0x2E => 0xE0_53, // Delete
        _ => 0,
    }
}

/// enigo `Key` → Win32 虚拟键（主键盘区布局无关的部分）。
///
/// 字母返回大写虚拟键（`VK_A`..`VK_Z` 与 ASCII 大写同值）；符号类字符不在
/// 此处映射（布局相关），由派发层经 `VkKeyScanW` 查询。
pub(crate) fn vk_of_key(key: enigo::Key) -> Option<u8> {
    use enigo::Key as K;
    Some(match key {
        K::A => 0x41,
        K::B => 0x42,
        K::C => 0x43,
        K::D => 0x44,
        K::E => 0x45,
        K::F => 0x46,
        K::G => 0x47,
        K::H => 0x48,
        K::I => 0x49,
        K::J => 0x4A,
        K::K => 0x4B,
        K::L => 0x4C,
        K::M => 0x4D,
        K::N => 0x4E,
        K::O => 0x4F,
        K::P => 0x50,
        K::Q => 0x51,
        K::R => 0x52,
        K::S => 0x53,
        K::T => 0x54,
        K::U => 0x55,
        K::V => 0x56,
        K::W => 0x57,
        K::X => 0x58,
        K::Y => 0x59,
        K::Z => 0x5A,
        K::Num0 => 0x30,
        K::Num1 => 0x31,
        K::Num2 => 0x32,
        K::Num3 => 0x33,
        K::Num4 => 0x34,
        K::Num5 => 0x35,
        K::Num6 => 0x36,
        K::Num7 => 0x37,
        K::Num8 => 0x38,
        K::Num9 => 0x39,
        K::F1 => 0x70,
        K::F2 => 0x71,
        K::F3 => 0x72,
        K::F4 => 0x73,
        K::F5 => 0x74,
        K::F6 => 0x75,
        K::F7 => 0x76,
        K::F8 => 0x77,
        K::F9 => 0x78,
        K::F10 => 0x79,
        K::F11 => 0x7A,
        K::F12 => 0x7B,
        K::F13 => 0x7C,
        K::F14 => 0x7D,
        K::F15 => 0x7E,
        K::F16 => 0x7F,
        K::F17 => 0x80,
        K::F18 => 0x81,
        K::F19 => 0x82,
        K::F20 => 0x83,
        K::F21 => 0x84,
        K::F22 => 0x85,
        K::F23 => 0x86,
        K::F24 => 0x87,
        K::Numpad0 => 0x60,
        K::Numpad1 => 0x61,
        K::Numpad2 => 0x62,
        K::Numpad3 => 0x63,
        K::Numpad4 => 0x64,
        K::Numpad5 => 0x65,
        K::Numpad6 => 0x66,
        K::Numpad7 => 0x67,
        K::Numpad8 => 0x68,
        K::Numpad9 => 0x69,
        K::Return => 0x0D,
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Space => 0x20,
        K::Escape => 0x1B,
        K::Control => 0x11,
        K::Shift => 0x10,
        K::Alt => 0x12,
        K::Meta => 0x5B, // VK_LWIN
        K::UpArrow => 0x26,
        K::DownArrow => 0x28,
        K::LeftArrow => 0x25,
        K::RightArrow => 0x27,
        K::Home => 0x24,
        K::End => 0x23,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::Insert => 0x2D,
        K::Delete => 0x2E,
        K::CapsLock => 0x14,
        K::Numlock => 0x90,
        K::Scroll => 0x91,
        K::PrintScr => 0x2C,
        _ => return None,
    })
}

/// 主键的 `WM_CHAR` 载荷（模拟真实输入生成规则）：
///
/// - 无修饰键：字母小写、数字原样、空格、Unicode 字符原样；
/// - 含 Shift：字母转大写；
/// - 含 Ctrl：转控制字符（`ch & 0x1F`，对齐真实键盘产生 `^A`..`^Z`）；
/// - 含 Alt 或无字符语义的键（方向键/F 键等）：无 `WM_CHAR`。
pub(crate) fn char_payload(main: enigo::Key, modifiers: &[enigo::Key]) -> Option<char> {
    use enigo::Key as K;
    let base = match main {
        K::A => Some('a'),
        K::B => Some('b'),
        K::C => Some('c'),
        K::D => Some('d'),
        K::E => Some('e'),
        K::F => Some('f'),
        K::G => Some('g'),
        K::H => Some('h'),
        K::I => Some('i'),
        K::J => Some('j'),
        K::K => Some('k'),
        K::L => Some('l'),
        K::M => Some('m'),
        K::N => Some('n'),
        K::O => Some('o'),
        K::P => Some('p'),
        K::Q => Some('q'),
        K::R => Some('r'),
        K::S => Some('s'),
        K::T => Some('t'),
        K::U => Some('u'),
        K::V => Some('v'),
        K::W => Some('w'),
        K::X => Some('x'),
        K::Y => Some('y'),
        K::Z => Some('z'),
        K::Num0 => Some('0'),
        K::Num1 => Some('1'),
        K::Num2 => Some('2'),
        K::Num3 => Some('3'),
        K::Num4 => Some('4'),
        K::Num5 => Some('5'),
        K::Num6 => Some('6'),
        K::Num7 => Some('7'),
        K::Num8 => Some('8'),
        K::Num9 => Some('9'),
        K::Space => Some(' '),
        K::Tab => Some('\t'),
        K::Return => Some('\r'),
        K::Escape => Some('\x1b'),
        K::Backspace => Some('\x08'),
        K::Unicode(ch) => Some(ch),
        _ => None,
    }?;
    if modifiers.contains(&K::Alt) {
        return None;
    }
    if modifiers.contains(&K::Control) {
        let upper = base.to_ascii_uppercase();
        return Some(char::from_u32(upper as u32 & 0x1F).unwrap_or(upper));
    }
    Some(if modifiers.contains(&K::Shift) {
        base.to_ascii_uppercase()
    } else {
        base
    })
}

#[cfg(test)]
#[path = "background_protocol_tests.rs"]
mod tests;
