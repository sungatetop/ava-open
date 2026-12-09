//! `prompt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn prompt_contains_key_sections() {
    let p = build_memory_prompt();
    for section in [
        "## How to save memories",
        "## Types of memory",
        "## What NOT to save",
        "## When to access memories",
        "## Before recommending from memory",
        "## Searching past context",
    ] {
        assert!(p.contains(section), "missing section: {section}");
    }
    // 四型都出现。
    for ty in ["user", "feedback", "project", "reference"] {
        assert!(p.contains(ty), "missing type: {ty}");
    }
    // 漂移防御标题（行动导向）。
    assert!(p.contains("Before recommending from memory"));
    // 会话历史检索引导（§3.3）：指向 session_search / session_read 工具。
    assert!(p.contains("`session_search`"));
    assert!(p.contains("`session_read`"));
}

#[test]
fn agent_system_prompts_carry_structured_save_rules() {
    for p in [extract_agent_system(), consolidate_agent_system()] {
        // 五个工具都在工具清单里（命名与 tool.rs 的 PascalCase 风格一致）。
        for tool in ["ListMemories", "ReadMemory", "SaveMemory", "UpdateMemory", "DeleteMemory"] {
            assert!(p.contains(tool), "missing tool: {tool}");
        }
        // 结构化保存规则：类型封闭 + 不保存什么 + 索引由代码维护。
        assert!(p.contains("user | feedback | project | reference"));
        assert!(p.contains("What NOT to save"));
        assert!(p.contains("maintained for you"));
    }
    assert!(extract_agent_system().contains("NO_UPDATE"));
    assert!(consolidate_agent_system().contains("Never invent new memories"));
    assert!(consolidate_agent_system().contains("never edit or delete MEMORY.md"));
}
