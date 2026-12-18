//! `ax_events` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 纯逻辑（keycode 表 / 序列构造 / 滚轮符号）跨平台可测；CGEvent 构造与投递
//! 仅 macOS 编译，由实机冒烟覆盖（ADR-008 D6）。

use enigo::Key;

use super::{
    char_key, char_utf16, click_sequence, double_click_sequence, drag_sequence, key_sequence,
    move_sequence, named_key, text_sequence, wheel_sequence, EventSpec, KeySpec, MouseButton,
    FLAG_ALT, FLAG_CONTROL, FLAG_META, FLAG_SHIFT,
};

fn key(keycode: u16, key_down: bool, flags: u64) -> EventSpec {
    EventSpec::Key { keycode, key_down, flags }
}

fn unicode_down(flags: u64, utf16: Vec<u16>) -> EventSpec {
    EventSpec::Unicode { keycode: 0, key_down: true, flags, utf16 }
}

#[test]
fn named_key_covers_carbon_keycode_table() {
    assert_eq!(named_key(Key::A), Some(KeySpec { keycode: 0, flag: 0 }));
    assert_eq!(named_key(Key::Num9), Some(KeySpec { keycode: 25, flag: 0 }));
    assert_eq!(named_key(Key::Num5), Some(KeySpec { keycode: 23, flag: 0 }));
    assert_eq!(named_key(Key::Return), Some(KeySpec { keycode: 36, flag: 0 }));
    assert_eq!(named_key(Key::Tab), Some(KeySpec { keycode: 48, flag: 0 }));
    assert_eq!(named_key(Key::Escape), Some(KeySpec { keycode: 53, flag: 0 }));
    assert_eq!(named_key(Key::CapsLock), Some(KeySpec { keycode: 57, flag: 0 }));
    assert_eq!(named_key(Key::F1), Some(KeySpec { keycode: 122, flag: 0 }));
    assert_eq!(named_key(Key::F20), Some(KeySpec { keycode: 90, flag: 0 }));
    assert_eq!(named_key(Key::Numpad8), Some(KeySpec { keycode: 91, flag: 0 }));
    assert_eq!(named_key(Key::Delete), Some(KeySpec { keycode: 117, flag: 0 }));
    assert_eq!(named_key(Key::UpArrow), Some(KeySpec { keycode: 126, flag: 0 }));
    assert_eq!(named_key(Key::Numlock), Some(KeySpec { keycode: 71, flag: 0 }));
}

#[test]
fn named_key_modifiers_carry_their_flags() {
    assert_eq!(named_key(Key::Control), Some(KeySpec { keycode: 59, flag: FLAG_CONTROL }));
    assert_eq!(named_key(Key::Shift), Some(KeySpec { keycode: 56, flag: FLAG_SHIFT }));
    assert_eq!(named_key(Key::Alt), Some(KeySpec { keycode: 58, flag: FLAG_ALT }));
    assert_eq!(named_key(Key::Meta), Some(KeySpec { keycode: 55, flag: FLAG_META }));
}

#[test]
fn named_key_rejects_keys_without_physical_mapping() {
    assert_eq!(named_key(Key::Insert), None);
    assert_eq!(named_key(Key::Scroll), None);
    assert_eq!(named_key(Key::PrintScr), None);
    assert_eq!(named_key(Key::F21), None);
    assert_eq!(named_key(Key::Unicode('a')), None);
}

#[test]
fn char_key_maps_ascii_with_shift_flags() {
    assert_eq!(char_key('a'), Some((0, 0)));
    assert_eq!(char_key('A'), Some((0, FLAG_SHIFT)));
    assert_eq!(char_key('Z'), Some((6, FLAG_SHIFT)));
    assert_eq!(char_key('5'), Some((23, 0)));
    assert_eq!(char_key('0'), Some((29, 0)));
    assert_eq!(char_key(' '), Some((49, 0)));
    assert_eq!(char_key('!'), Some((18, FLAG_SHIFT)));
    assert_eq!(char_key('~'), Some((50, FLAG_SHIFT)));
    assert_eq!(char_key('+'), Some((24, FLAG_SHIFT)));
    assert_eq!(char_key('中'), None);
    assert_eq!(char_key('\n'), None);
}

#[test]
fn char_utf16_encodes_bmp_and_surrogate_pairs() {
    assert_eq!(char_utf16('a'), vec![0x61]);
    assert_eq!(char_utf16('中'), vec![0x4E2D]);
    assert_eq!(char_utf16('😀'), vec![0xD83D, 0xDE00]);
}

#[test]
fn key_sequence_accumulates_and_unwinds_modifier_flags() {
    let modifiers = [
        KeySpec { keycode: 59, flag: FLAG_CONTROL },
        KeySpec { keycode: 56, flag: FLAG_SHIFT },
    ];
    let both = FLAG_CONTROL | FLAG_SHIFT;
    assert_eq!(
        key_sequence(&modifiers, 8, 0, None),
        vec![
            key(59, true, FLAG_CONTROL),
            key(56, true, both),
            key(8, true, both),
            key(8, false, both),
            key(56, false, FLAG_CONTROL),
            key(59, false, 0),
        ]
    );
}

#[test]
fn key_sequence_unicode_main_key_releases_without_main_flag() {
    // Shift 由 modifiers 给出（大写字符经 build_key_specs 提升为 shift 修饰），
    // main up 的 flags 须保留修饰累积值；main 自身 flag 不进 up 事件。
    let modifiers = [KeySpec { keycode: 56, flag: FLAG_SHIFT }];
    assert_eq!(
        key_sequence(&modifiers, 0, 0, Some(char_utf16('A'))),
        vec![
            key(56, true, FLAG_SHIFT),
            unicode_down(FLAG_SHIFT, vec![0x41]),
            key(0, false, FLAG_SHIFT),
            key(56, false, 0),
        ]
    );
}

#[test]
fn text_sequence_injects_unicode_and_control_keys() {
    assert_eq!(
        text_sequence("a\nb"),
        vec![
            unicode_down(0, vec![0x61]),
            key(0, false, 0),
            key(36, true, 0),
            key(36, false, 0),
            unicode_down(0, vec![0x62]),
            key(0, false, 0),
        ]
    );
}

#[test]
fn text_sequence_merges_crlf_and_maps_tab() {
    assert_eq!(text_sequence("\r\n"), text_sequence("\n"));
    assert_eq!(text_sequence("\r"), text_sequence("\n"));
    assert_eq!(text_sequence("\t"), vec![key(48, true, 0), key(48, false, 0)]);
}

#[test]
fn click_sequence_prepends_hover_move() {
    let point = [10.0, 20.0];
    assert_eq!(
        click_sequence(MouseButton::Left, 1, point),
        vec![
            EventSpec::Mouse { mouse_type: 5, button: 0, click_state: 0, point },
            EventSpec::Mouse { mouse_type: 1, button: 0, click_state: 1, point },
            EventSpec::Mouse { mouse_type: 2, button: 0, click_state: 1, point },
        ]
    );
    assert_eq!(
        click_sequence(MouseButton::Middle, 1, point),
        vec![
            EventSpec::Mouse { mouse_type: 5, button: 0, click_state: 0, point },
            EventSpec::Mouse { mouse_type: 25, button: 2, click_state: 1, point },
            EventSpec::Mouse { mouse_type: 26, button: 2, click_state: 1, point },
        ]
    );
}

#[test]
fn double_click_marks_second_pair_with_click_state_two() {
    let point = [1.0, 2.0];
    let events = double_click_sequence(point);
    assert_eq!(events.len(), 5);
    assert_eq!(
        events[3..],
        [
            EventSpec::Mouse { mouse_type: 1, button: 0, click_state: 2, point },
            EventSpec::Mouse { mouse_type: 2, button: 0, click_state: 2, point },
        ]
    );
}

#[test]
fn drag_and_move_sequences_stay_at_target_point() {
    let point = [3.0, 4.0];
    assert_eq!(
        move_sequence(point),
        vec![EventSpec::Mouse { mouse_type: 5, button: 0, click_state: 0, point }]
    );
    assert_eq!(
        drag_sequence(point),
        vec![
            EventSpec::Mouse { mouse_type: 1, button: 0, click_state: 1, point },
            EventSpec::Mouse { mouse_type: 6, button: 0, click_state: 1, point },
            EventSpec::Mouse { mouse_type: 2, button: 0, click_state: 1, point },
        ]
    );
}

#[test]
fn wheel_sequence_matches_windows_wheel_signs() {
    let point = [0.0, 0.0];
    let wheel = |direction: &str| wheel_sequence(direction, 3, point);
    assert_eq!(wheel("up"), Ok(vec![EventSpec::Scroll { wheel1: 3, wheel2: 0, point }]));
    assert_eq!(wheel("down"), Ok(vec![EventSpec::Scroll { wheel1: -3, wheel2: 0, point }]));
    assert_eq!(wheel("left"), Ok(vec![EventSpec::Scroll { wheel1: 0, wheel2: -3, point }]));
    assert_eq!(wheel("right"), Ok(vec![EventSpec::Scroll { wheel1: 0, wheel2: 3, point }]));
    assert!(wheel("diagonal").is_err());
}
