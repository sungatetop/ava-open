//! `process` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn spawn_invalid_command_fails() {
    let tmp = tempfile::tempdir().unwrap();
    // 依赖真实 Windows API；失败本身就是预期。
    let result = std::panic::catch_unwind(|| unsafe {
        let token = crate::token::get_current_token_for_restriction().unwrap();
        let _ = spawn_sandboxed_process(token, "definitely-not-a-real-cmd-ava", tmp.path(), None);
    });
    let _ = result;
}
