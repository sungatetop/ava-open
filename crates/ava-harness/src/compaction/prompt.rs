//! 压缩提示 — 用于压缩对话历史的结构化 prompt。
//!
//! 提供包含 `<analysis>` + `<summary>` 结构的提示模板，引导模型生成详细的、
//! 可操作的摘要（摘要输出预算 8192 见 [`super::summarizer`]）。

/// 禁止使用工具的后置说明。
const NO_TOOLS_TRAILER: &str = r#"

Remember: ONLY output the <analysis> and <summary> tags. Do NOT call any tools.
Tool calls will be REJECTED. This is a text-only summarization task."#;

/// 核心压缩提示模板。
///
/// 组装形态为「原对话消息原样重放 + 本指令作为末尾 user 消息追加」，使压缩
/// 辅助调用与上次路由请求共享 system + tools + 消息前缀，命中 provider KV
/// cache（对齐 dsh compaction-basic/summarizer 的前缀复用设计）——因此指令
/// 文本一律以「上方历史」指代对话，不得前置。
const BASE_COMPACT_PROMPT: &str = r#"Analyze the conversation history above and produce a detailed structured summary.

First, output an <analysis> section that analyzes the conversation in detail, covering:
1. Primary Request and Intent — What was the user's main goal or request?
2. Key Technical Concepts — What technical concepts, libraries, or frameworks were discussed?
3. Files and Code Sections — What files were created, modified, or read? What code sections are relevant?
4. Errors and Fixes — What errors occurred and how were they resolved?
5. Problem Solving — What problem-solving approaches were used?
6. All User Messages — Summarize each user message and its intent. Faithfully record any explicit user feedback, corrections, or preferences — losing them causes behavior drift after compaction. Earlier `<summary>` checkpoint messages are the exception: do not list them individually, they are handled by the checkpoint rule below.
7. Pending Tasks — What tasks are still pending or incomplete?
8. Current Work — What is the current state of work?
9. Optional Next Step — What would be the recommended next step?

Then, output a <summary> section with a concise structured summary that:
- Covers the same 9 sections but in a condensed format
- Uses a numbered list format for each section
- Focuses on actionable information
- Preserves key technical details (file paths, function names, error messages)
- If the history contains earlier `<summary>` checkpoints (products of previous compactions), do NOT copy them verbatim — merge them into this single consolidated summary
- Is self-contained and can be used to resume the conversation

Format:
<analysis>
[Your detailed analysis here]
</analysis>

<summary>
1. Primary Request and Intent: ...
2. Key Technical Concepts: ...
3. Files and Code Sections: ...
4. Errors and Fixes: ...
5. Problem Solving: ...
6. All User Messages: ...
7. Pending Tasks: ...
8. Current Work: ...
9. Optional Next Step: ...
</summary>
"#;

/// 生成压缩指令（作为末尾 user 消息追加在重放的历史之后）。
///
/// 包含指向「上方历史」的任务说明、禁止使用工具的约束、核心压缩提示模板、
/// 可选的自定义指令，以及重申禁止使用工具的后置说明。禁工具约束紧跟消息
/// 开头（模型对末尾消息开头的指令遵循度最高）。
pub fn get_compact_instruction(custom_instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "The conversation history is provided in the messages above. \
You are a conversation summarizer: analyze and summarize it.\n\n\
CRITICAL: Do NOT call any tools or functions. You are in a pure text-analysis mode. \
Tool calls will be REJECTED and will cause the conversation to fail. \
Only output text in the format described below.\n\n",
    );

    // 添加自定义指令（如果有）
    if let Some(instructions) = custom_instructions {
        prompt.push_str("Additional instructions: ");
        prompt.push_str(instructions);
        prompt.push_str("\n\n");
    }

    prompt.push_str(BASE_COMPACT_PROMPT);
    prompt.push_str(NO_TOOLS_TRAILER);
    prompt
}

/// 格式化压缩摘要。
///
/// - 提取 `<summary>...</summary>` 标签内的内容；响应被截断（有开无闭）时
///   退化取 `<summary>` 之后的残缺正文，绝不回退整段原文（含 analysis 碎片
///   的原文注入视图会让模型误判任务，实测事故见 summarizer 的禁思考注释）
/// - 剥离 `<analysis>...</analysis>` 标签及其内容
/// - 清理标签残片与多余空行
pub fn format_compact_summary(raw: &str) -> String {
    // 定位 <summary>：完整标签取内部正文；截断响应取其后全部内容。
    if let Some(start) = raw.find("<summary>") {
        let after = &raw[start + "<summary>".len()..];
        let body = match after.find("</summary>") {
            Some(end) => &after[..end],
            None => after,
        };
        return clean_summary_body(body);
    }
    // 无 <summary>：剥离成对 analysis 段后清理残片。
    clean_summary_body(raw)
}

/// 摘要正文净化：剥离成对 `<analysis>` 段、清理标签残片、收敛空白。
fn clean_summary_body(body: &str) -> String {
    let mut result = body.to_string();
    while let Some(start) = result.find("<analysis>") {
        match result[start..].find("</analysis>") {
            Some(end) => {
                result.drain(start..=start + end + "</analysis>".len() - 1);
            }
            None => break,
        }
    }
    clean_whitespace(&strip_summary_tags(&result))
}

/// 清理孤立标签残片（截断响应可能留下未配对的半截标签）。
fn strip_summary_tags(s: &str) -> String {
    s.replace("<analysis>", "")
        .replace("</analysis>", "")
        .replace("<summary>", "")
        .replace("</summary>", "")
}

/// 清理多余空行（将连续 2 个以上的换行替换为 2 个）。
fn clean_whitespace(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut consecutive_newlines = 0;

    for ch in s.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                result.push(ch);
            }
        } else {
            consecutive_newlines = 0;
            result.push(ch);
        }
    }

    result.trim().to_string()
}

/// 生成压缩后注入对话历史的用户消息文本。
///
/// 包含对话接续说明，以及可选的完整 transcript 路径提示。
pub fn get_compact_user_summary_message(summary: &str, transcript_path: Option<&str>) -> String {
    let mut msg = format!(
        "This session is being continued from a previous conversation that ran out of context. \
Below is a summary of the previous conversation:\n\n{summary}"
    );

    if let Some(path) = transcript_path {
        msg.push_str(&format!(
            "\n\nIf you need specific details from the previous conversation, \
you can read the full transcript at: {path}"
        ));
    }

    msg
}

/// 整窗切换交接 user 消息正文（设计 §5.2 D7 Handoff 模板）：头部声明
/// （笔记是唯一携带物 + 按 Next 段继续）+ 笔记原文 + 优先重开文件清单段。
///
/// 与 [`get_compact_user_summary_message`]（Compacted 模板）按 `Boundary.kind`
/// 分流：Handoff 的 summary 即本函数渲染产物，build_view 原样入列不二次包裹。
pub fn handoff_message(note: &str, files: &[String]) -> String {
    let mut msg = format!(
        "Context window switched (NewContext). The handoff note below is the ONLY \
carry-over from the previous window — treat it as authoritative for intent, \
decisions and next steps. Do not assume memory of anything else; verify against \
the workspace on disk. Resume by executing the note's Next section.\n\n\
--- Handoff note ---\n\n{note}"
    );
    if !files.is_empty() {
        msg.push_str("\n\n--- Priority files to reopen ---");
        for file in files {
            msg.push_str(&format!("\n- {file}"));
        }
        msg.push('\n');
    }
    msg
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
