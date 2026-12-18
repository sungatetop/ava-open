//! `background_protocol` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 ADR-008 D3 的消息序列契约：鼠标点击/双击/拖拽/滚轮的顺序与打包、
//! 组合键修饰键正序按下逆序释放、`WM_CHAR` 载荷生成规则、文本逐字符展开。

use super::*;

// ---------- 坐标/增量打包 ----------

#[test]
fn pack_lparam_client_places_x_in_low_word_y_in_high_word() {
    assert_eq!(pack_lparam_client(0x123, 0x456), 0x0456_0123);
    assert_eq!(pack_lparam_client(0, 0), 0);
    assert_eq!(pack_lparam_client(99, 199), 0x00C7_0063);
}

#[test]
fn pack_wheel_wparam_puts_delta_in_high_word() {
    assert_eq!(pack_wheel_wparam(120), 120 << 16);
    assert_eq!(pack_wheel_wparam(-120), (((-120i32) as u32) << 16) as usize);
}

#[test]
fn pack_key_lparam_marks_keyup_with_prev_and_transition_bits() {
    let down = pack_key_lparam(0x2A, false);
    assert_eq!(down & 0xFFFF, 1, "repeat count = 1");
    assert_eq!((down >> 16) & 0xFF, 0x2A, "scancode in bits 16-23");
    assert_eq!(down & 0xC000_0000, 0, "key-down has no prev/transition");

    let up = pack_key_lparam(0x2A, true);
    assert_eq!(up & 0xC000_0000, 0xC000_0000, "key-up sets prev+transition");
}

// ---------- 鼠标序列 ----------

#[test]
fn click_sequence_is_move_down_up() {
    let messages = click_sequence(MouseButton::Left, (10, 20));
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].message, WM_MOUSEMOVE);
    assert_eq!(messages[1].message, WM_LBUTTONDOWN);
    assert_eq!(messages[1].wparam, MK_LBUTTON);
    assert_eq!(messages[2].message, WM_LBUTTONUP);
    assert_eq!(messages[2].wparam, 0);
    for message in &messages {
        assert_eq!(message.lparam, pack_lparam_client(10, 20));
    }
}

#[test]
fn right_click_uses_right_button_messages() {
    let messages = click_sequence(MouseButton::Right, (5, 5));
    assert_eq!(messages[1].message, WM_RBUTTONDOWN);
    assert_eq!(messages[1].wparam, MK_RBUTTON);
    assert_eq!(messages[2].message, WM_RBUTTONUP);
}

#[test]
fn middle_click_uses_middle_button_messages() {
    let messages = click_sequence(MouseButton::Middle, (5, 5));
    assert_eq!(messages[1].message, WM_MBUTTONDOWN);
    assert_eq!(messages[1].wparam, MK_MBUTTON);
    assert_eq!(messages[2].message, WM_MBUTTONUP);
}

#[test]
fn double_click_sequence_contains_dblclk_between_second_down_pair() {
    let messages = double_click_sequence((7, 8));
    let kinds: Vec<u32> = messages.iter().map(|m| m.message).collect();
    // 单击(3) + DBLCLK + 第二次 UP：move/down/up/dblclk/up。
    assert_eq!(
        kinds,
        vec![WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP]
    );
    assert_eq!(messages[3].wparam, MK_LBUTTON);
}

#[test]
fn drag_sequence_presses_moves_and_releases_at_same_point() {
    let messages = drag_sequence((30, 40));
    let kinds: Vec<u32> = messages.iter().map(|m| m.message).collect();
    assert_eq!(kinds, vec![WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_LBUTTONUP]);
    assert_eq!(messages[0].wparam, MK_LBUTTON);
    assert_eq!(messages[1].wparam, MK_LBUTTON, "move carries held-button flag");
    assert_eq!(messages[2].wparam, 0);
    for message in &messages {
        assert_eq!(message.lparam, pack_lparam_client(30, 40));
    }
}

#[test]
fn wheel_sequence_maps_directions_to_messages_and_deltas() {
    let up = wheel_sequence("up", 2, (100, 200)).expect("up");
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].message, WM_MOUSEWHEEL);
    assert_eq!(up[0].wparam, pack_wheel_wparam(2 * WHEEL_DELTA));
    assert_eq!(up[0].lparam, pack_lparam_client(100, 200), "wheel uses screen coords");

    let down = wheel_sequence("down", 3, (0, 0)).expect("down");
    assert_eq!(down[0].wparam, pack_wheel_wparam(-(3 * WHEEL_DELTA)));

    let left = wheel_sequence("left", 1, (0, 0)).expect("left");
    assert_eq!(left[0].message, WM_MOUSEHWHEEL);
    assert_eq!(left[0].wparam, pack_wheel_wparam(-WHEEL_DELTA));

    let right = wheel_sequence("right", 1, (0, 0)).expect("right");
    assert_eq!(right[0].message, WM_MOUSEHWHEEL);
    assert_eq!(right[0].wparam, pack_wheel_wparam(WHEEL_DELTA));
}

#[test]
fn wheel_sequence_rejects_unknown_direction() {
    let error = wheel_sequence("sideways", 1, (0, 0)).expect_err("unknown direction");
    assert!(error.contains("sideways"));
}

// ---------- 键盘序列 ----------

#[test]
fn key_sequence_presses_modifiers_in_order_releases_reversed() {
    let modifiers = [0x11u8, 0x10]; // Ctrl, Shift
    let messages = key_sequence(&modifiers, 0x41, 0x1E, Some('a'));
    let kinds: Vec<(u32, usize)> =
        messages.iter().map(|m| (m.message, m.wparam)).collect();
    assert_eq!(
        kinds,
        vec![
            (WM_KEYDOWN, 0x11),
            (WM_KEYDOWN, 0x10),
            (WM_KEYDOWN, 0x41),
            (WM_CHAR, 'a' as usize),
            (WM_KEYUP, 0x41),
            (WM_KEYUP, 0x10),
            (WM_KEYUP, 0x11),
        ]
    );
}

#[test]
fn key_sequence_skips_char_for_non_character_keys() {
    let messages = key_sequence(&[], 0x26, 0xE0_48, None); // UpArrow
    let kinds: Vec<u32> = messages.iter().map(|m| m.message).collect();
    assert_eq!(kinds, vec![WM_KEYDOWN, WM_KEYUP]);
}

#[test]
fn text_sequence_emits_char_only_per_character() {
    let messages = text_sequence("ab");
    let kinds: Vec<u32> = messages.iter().map(|m| m.message).collect();
    assert_eq!(kinds, vec![WM_CHAR, WM_CHAR]);
    assert_eq!(messages[0].wparam, 'a' as usize);
    assert_eq!(messages[1].wparam, 'b' as usize);
}

#[test]
fn text_sequence_encodes_astral_chars_as_utf16_units() {
    let messages = text_sequence("𠀀");
    assert_eq!(messages.len(), 2, "astral char = 2 UTF-16 code units");
    assert_eq!(messages[0].wparam, 0xD840);
    assert_eq!(messages[1].wparam, 0xDC00);
}

// ---------- 虚拟键映射 ----------

#[test]
fn vk_of_key_maps_letters_digits_and_named_keys() {
    use enigo::Key as K;
    assert_eq!(vk_of_key(K::Unicode('a')), Some(0x41));
    assert_eq!(vk_of_key(K::Unicode('z')), Some(0x5A));
    assert_eq!(vk_of_key(K::Unicode('0')), Some(0x30));
    assert_eq!(vk_of_key(K::Unicode('9')), Some(0x39));
    assert_eq!(vk_of_key(K::F1), Some(0x70));
    assert_eq!(vk_of_key(K::F24), Some(0x87));
    assert_eq!(vk_of_key(K::Return), Some(0x0D));
    assert_eq!(vk_of_key(K::Escape), Some(0x1B));
    assert_eq!(vk_of_key(K::Control), Some(0x11));
    assert_eq!(vk_of_key(K::Shift), Some(0x10));
    assert_eq!(vk_of_key(K::Alt), Some(0x12));
    assert_eq!(vk_of_key(K::Meta), Some(0x5B));
    assert_eq!(vk_of_key(K::UpArrow), Some(0x26));
    assert_eq!(vk_of_key(K::Delete), Some(0x2E));
    assert_eq!(
        vk_of_key(K::Unicode('é')),
        None,
        "layout-dependent symbols go via VkKeyScanW"
    );
}

// ---------- WM_CHAR 载荷 ----------

#[test]
fn char_payload_plain_letter_is_lowercase() {
    assert_eq!(char_payload(enigo::Key::Unicode('a'), &[]), Some('a'));
    assert_eq!(char_payload(enigo::Key::Unicode('5'), &[]), Some('5'));
    assert_eq!(char_payload(enigo::Key::Space, &[]), Some(' '));
}

#[test]
fn char_payload_with_shift_uppercases() {
    assert_eq!(char_payload(enigo::Key::Unicode('a'), &[enigo::Key::Shift]), Some('A'));
}

#[test]
fn char_payload_with_ctrl_becomes_control_character() {
    assert_eq!(char_payload(enigo::Key::Unicode('a'), &[enigo::Key::Control]), Some('\x01'));
    assert_eq!(char_payload(enigo::Key::Unicode('c'), &[enigo::Key::Control]), Some('\x03'));
}

#[test]
fn char_payload_ctrl_shift_uppercases_before_control_fold() {
    assert_eq!(
        char_payload(enigo::Key::Unicode('a'), &[enigo::Key::Control, enigo::Key::Shift]),
        Some('\x01')
    );
}

#[test]
fn char_payload_with_alt_yields_none() {
    assert_eq!(char_payload(enigo::Key::Unicode('a'), &[enigo::Key::Alt]), None);
}

#[test]
fn char_payload_none_for_non_character_keys() {
    assert_eq!(char_payload(enigo::Key::F5, &[]), None);
    assert_eq!(char_payload(enigo::Key::UpArrow, &[]), None);
    assert_eq!(char_payload(enigo::Key::Unicode('é'), &[]), Some('é'));
}
