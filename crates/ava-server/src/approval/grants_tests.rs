//! `grants` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn grants_roundtrip() {
    let mut g = SessionGrants::new();
    g.allow_tool("WriteFile");
    g.allow_command("npm test");
    assert!(g.is_tool_allowed("WriteFile"));
    assert!(g.is_command_allowed("npm test"));
    assert!(!g.is_tool_allowed("bash"));

    assert!(g.clear_tool("WriteFile"));
    assert!(!g.is_tool_allowed("WriteFile"));
    g.clear_all();
    assert!(g.is_empty());
}
