//! `winutil` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn quote_arg_with_spaces() {
    assert_eq!(quote_windows_arg("hello world"), "\"hello world\"");
    assert_eq!(quote_windows_arg("plain"), "plain");
}

#[test]
fn quote_arg_with_trailing_backslash() {
    assert_eq!(quote_windows_arg("C:\\path "), "\"C:\\path \"");
    // 带空格时需要引号，空格前反斜杠无需转义（它不紧跟引号）。
    assert_eq!(quote_windows_arg("C:\\path\\ "), "\"C:\\path\\ \"");
    // 无空格/引号时不加引号，尾反斜杠原样保留。
    assert_eq!(quote_windows_arg("C:\\path\\"), "C:\\path\\");
}
