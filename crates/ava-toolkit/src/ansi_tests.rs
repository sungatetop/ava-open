//! `ansi` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn strip(inputs: &[&[u8]]) -> String {
    let mut st = AnsiStripper::new();
    let mut out = String::new();
    for i in inputs {
        st.feed(i, &mut out);
    }
    out
}

#[test]
fn keeps_plain_text() {
    assert_eq!(strip(&[b"hello world\n"]), "hello world\n");
}

#[test]
fn strips_csi_sequences() {
    // 光标移动 + 颜色 + 擦除
    assert_eq!(strip(&[b"\x1b[2J\x1b[H\x1b[31mred\x1b[0m"]), "red");
    // Windows 常见：反显 + 定位
    assert_eq!(strip(&[b"\x1b[7m>\x1b[27m\x1b[3;5H"]), ">");
}

#[test]
fn strips_osc_with_bel_and_st_terminators() {
    assert_eq!(strip(&[b"\x07pre\x1b]0;title\x07post"]), "prepost");
    assert_eq!(strip(&[b"\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\"]), "link");
}

#[test]
fn strips_escape_and_intermediate_sequences() {
    // 字符集切换 ESC ( B；单字符转义 ESC 7 / ESC 8
    assert_eq!(strip(&[b"\x1b(Bab\x1b7cd\x1b8"]), "abcd");
}

#[test]
fn crlf_becomes_lf_and_drops_control_chars() {
    assert_eq!(strip(&[b"line1\r\nline2\r"]), "line1\nline2");
    assert_eq!(strip(&[b"a\x00\x01\x7fb"]), "ab");
    assert_eq!(strip(&[b"keep\ttab"]), "keep\ttab");
}

#[test]
fn escape_split_across_feeds() {
    // CSI 序列被 8KB 边界切开仍完整剥离
    assert_eq!(strip(&[b"\x1b", b"[31mred"]), "red");
    assert_eq!(strip(&[b"\x1b[3", b"1mred"]), "red");
    // OSC ST 终止符跨块
    assert_eq!(strip(&[b"\x1b]0;t", b"i\x1b", b"\\done"]), "done");
}

#[test]
fn utf8_multibyte_split_across_feeds() {
    let s = "中文输出";
    let bytes = s.as_bytes();
    // 从任意字节边界切开，拼接结果必须无损
    for cut in 1..bytes.len() {
        assert_eq!(strip(&[&bytes[..cut], &bytes[cut..]]), s, "cut at {cut}");
    }
}
