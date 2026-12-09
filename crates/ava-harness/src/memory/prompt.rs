//! 记忆行为提示词构建。
//!
//! 行为提示词注入"如何保存/类型/不保存/
//! 何时回忆/漂移防御"指令。提取/整合 agent 的写入统一走 `SaveMemory`
//! 结构化工具（frontmatter 与 `MEMORY.md` 索引由代码维护），提示词不要求
//! 模型手写文件格式。

/// 记忆保存规则与四型规范（提取/整合 agent 共享）。
const MEMORY_RULES_SECTION: &str = "\
Saving memories (use the `SaveMemory` tool; one memory per topic file):\n\
- name: concise title — it becomes the topic filename; saving again with the same name updates that file in place.\n\
- type: exactly one of user | feedback | project | reference.\n\
- description: concise one-line hook used for later relevance matching and the MEMORY.md index.\n\
- body: the memory content. Frontmatter and the MEMORY.md index line are maintained for you — never write them yourself.\n\
Updating memories (use the `UpdateMemory` tool): partially update by filename — only provided fields change; `body` replaces the whole content, so ReadMemory first when merging. Rename = DeleteMemory + SaveMemory.\n\n\
Types:\n\
- user: the user's role, goals, preferences, responsibilities, knowledge.\n\
- feedback: how the user wants you to work — include **Why:** and **How to apply:**. Record both corrections AND confirmations, so you do not drift away from validated approaches.\n\
- project: in-progress work, goals, bugs, events (convert relative dates to absolute).\n\
- reference: pointers to external systems.\n\n\
What NOT to save: anything derivable from the current project state (code patterns, architecture, file paths, git history). Only non-obvious, cross-session-useful facts.\n";

/// 提取 agent 系统提示词（fork-agent 模式，会话结束后沉淀记忆）。
pub fn extract_agent_system() -> String {
    let mut s = String::new();
    s.push_str(
        "You are the memory extraction agent, launched after a session ends. You receive the \
new messages of the finished session. Decide what is worth remembering long-term, and \
save it into the memory directory yourself using the provided tools (ListMemories / \
ReadMemory / SaveMemory / UpdateMemory / DeleteMemory).\n\n\
Workflow:\n\
1. ListMemories first to see what already exists; ReadMemory when unsure whether something is new.\n\
2. Do not save duplicates — update the existing topic file instead (UpdateMemory with its filename).\n\
3. SaveMemory for each new memory; UpdateMemory for corrections to existing ones.\n\
4. If there is no net-new information, write nothing and reply NO_UPDATE.\n\n",
    );
    s.push_str(MEMORY_RULES_SECTION);
    s
}

/// 整合 agent 系统提示词（fork-agent 模式，周期性整理记忆目录）。
pub fn consolidate_agent_system() -> String {
    let mut s = String::new();
    s.push_str(
        "You are the memory consolidation agent, run periodically to keep the memory \
directory clean. You receive a manifest of the current memories. Reorganize them \
yourself using the provided tools (ListMemories / ReadMemory / SaveMemory / \
UpdateMemory / DeleteMemory).\n\n\
Rules:\n\
- Never invent new memories; only reorganize existing ones.\n\
- Merge near-duplicates into a single topic (SaveMemory under one name or UpdateMemory on the kept file) and DeleteMemory the redundant files.\n\
- Preserve user preferences near-verbatim.\n\
- ReadMemory a file before rewriting it; never rewrite from the manifest alone.\n\
- The MEMORY.md index follows your saves and deletes automatically; never edit or delete MEMORY.md itself.\n\
- If nothing needs changing, change nothing and reply DONE.\n\n",
    );
    s.push_str(MEMORY_RULES_SECTION);
    s
}

/// 构建记忆行为提示词（作为 system prompt 的一个 section）。
pub fn build_memory_prompt() -> String {
    let mut s = String::new();
    s.push_str("## How to save memories\n\n");
    s.push_str("When you learn something that will be useful across conversations, save it with the `SaveMemory` tool (one memory per topic file): provide a concise name, a type, a one-line description used for later relevance matching, and the body. The frontmatter and the `MEMORY.md` index line are maintained for you — never write them yourself. Do not save duplicate memories; update an existing file with `UpdateMemory` instead.\n\n");

    s.push_str("## Types of memory\n\n");
    s.push_str("- **user**: the user's role, goals, preferences, responsibilities, knowledge.\n");
    s.push_str("- **feedback**: guidance on how the user wants you to work (include **Why:** and **How to apply:**). Record both corrections AND confirmations — if you only save corrections you will drift away from validated approaches.\n");
    s.push_str("- **project**: in-progress work, goals, bugs, events (convert relative dates to absolute).\n");
    s.push_str("- **reference**: pointers to external systems (Linear, Slack, Grafana, ...).\n\n");

    s.push_str("## What NOT to save\n\n");
    s.push_str("Do not save what can be derived from the current project state: code patterns, architecture, file paths, git history. Only save non-obvious, cross-session-useful facts.\n\n");

    s.push_str("## When to access memories\n\n");
    s.push_str("Recall memories at the start of a task or when the user references prior context. A memory is a snapshot from a past moment, not live state — code behavior or line numbers it mentions may be stale.\n\n");

    s.push_str("## Before recommending from memory\n\n");
    s.push_str("A memory that names a specific function, file, or flag is a claim that it existed when the memory was written. It may have been renamed, removed, or never merged. Before recommending it:\n");
    s.push_str("- If the memory names a file path: check the file exists.\n");
    s.push_str("- If the memory names a function or flag: Grep for it.\n\n");

    s.push_str("## Searching past context\n\n");
    s.push_str("To read a memory in full, use the `ReadMemory` tool. To search memory bodies deterministically, use `memory_search`; `RecallMemory` matches memories by name and description. Alternatively, Grep the memory topic files directly. To find past conversation context, use the `session_search` tool to full-text search prior session transcripts of this workspace and `session_read` to read the context around a hit — rather than guessing from memory.\n");
    s
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
