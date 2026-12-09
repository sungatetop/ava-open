//! `pty_interactive` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

// 注：依赖真实 ConPTY 的交互测试（spawn 读输出 / write / kill）已移除
// ——GitHub Windows runner 上 ConPTY 输出捕获不可用，无法稳定测试；缓冲
// 语义由下方无进程的最小会话测试覆盖。

#[test]
fn take_output_keeps_incomplete_utf8_tail() {
    let session = bare_session_for_test();
    // "中" = E4 B8 AD：只喂前两个字节，应保留尾部等待补齐。
    session.push_bytes(&[0xE4, 0xB8]);
    assert!(session.take_output().is_empty());
    session.push_bytes(&[0xAD]);
    assert_eq!(session.take_output(), "中".as_bytes());
}

/// 无进程的最小会话构造（仅供缓冲语义测试）。
fn bare_session_for_test() -> InteractivePtySession {
    InteractivePtySession {
        buf: Mutex::new(Vec::new()),
        writer: Mutex::new(None),
        killer: Mutex::new(None),
        master: Mutex::new(None),
        pid: Mutex::new(None),
        status: Mutex::new(InteractiveStatus::Running),
    }
}
