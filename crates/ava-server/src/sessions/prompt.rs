//! 回合级提示词注入文本生成（纯函数，无会话状态依赖）。
//!
//! 覆盖两类注入源：指令文件加载提示、mention 路由规则（专家/技能/插件）。
//! 组合这些函数的编排胶水（读 `SessionService` 字段）留在
//! `SessionService::collect_mention_injection` / `plugin_mention_injection`。
//!
//! 注：`/swarm` directive 提示词已迁移为状态型 system-reminder（swarm source，
//! 见 `session_run/reminders.rs`），本模块不再生成斜杠命令提示词。

use super::MentionInput;

/// 指令文件加载提示（纯函数，便于单测）：`files` 为空返回 None，否则列出已加载
/// 文件名（供前端 toast 展示）。
pub(super) fn instructions_notice(
    files: &[crate::instructions::InstructionFile],
) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let names = files
        .iter()
        .map(|f| {
            f.path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join("、");
    Some(format!("已加载项目指令文件：{names}"))
}

/// 生成单个 mention 的注入文本（纯函数，便于单测）。
///
/// - `@agent_id`：返回强制委派规则（若专家存在）或不可用提示。
/// - `#skill`：返回「优先使用该技能」提示。
/// - `plugin`：不在本函数处理（由 `SessionService::plugin_mention_injection` 读取插件上下文）。
/// - 其他类型/未知：返回 None（不注入）。
pub(super) fn mention_injection(
    def: Option<&ava_toolkit::ExpertDef>,
    m: &MentionInput,
) -> Option<String> {
    match m.r#type.as_str() {
        "agent_id" => {
            if let Some(def) = def {
                Some(format!(
                    "用户本轮明确 mention 了专家智能体（@{}）。\n\
                     ====== MANDATORY ROUTING RULE ======\n\
                     - 当任务适合委派给该专家智能体时，必须使用 `DelegateToExpert` 工具，\
                     参数 agent_type=\"{}\"。\n\
                     - 不要自行用其他工具处理本可委派给该专家的任务。\n\
                     ====== Expert Agent Profile ======\n\
                     - agent_type: {}\n- name: {}\n- role: {}\n- background: {}\n- skills: {:?}\n",
                    def.agent_name,
                    def.agent_type,
                    def.agent_type,
                    def.agent_name,
                    def.agent_role,
                    def.agent_background,
                    def.skills
                ))
            } else {
                Some(format!(
                    "用户 mention 的专家智能体（@{}）当前不可用，请忽略该 mention。",
                    m.name
                ))
            }
        }
        "skill" => Some(format!(
            "用户本轮 mention 了技能（#{}），如任务相关请优先使用该技能完成。",
            m.name
        )),
        _ => None,
    }
}

/// 插件 mention 不可用提示（未安装 / 已禁用）：告知模型忽略该 mention，不臆测能力。
pub(super) fn plugin_mention_unavailable(token: &str) -> String {
    format!(
        "用户 mention 的插件（#Plugin:{{{token}}}）当前不可用或未安装，\
         请忽略该 mention 并直接处理用户请求的其余部分，不要臆测该插件的能力。"
    )
}

/// 渲染插件 mention 的注入文本（纯函数，便于单测）：逐条列出插件能力清单
/// （文档/技能/MCP server/智能体预设/资源）；`skill_name` 存在时聚焦该插件技能。
pub(super) fn render_plugin_mention(
    ctx: &crate::plugins::PluginContext,
    plugin_id: &str,
    skill_name: Option<&str>,
) -> String {
    let doc_line = ctx
        .doc_path
        .as_ref()
        .map(|p| format!("- plugin_doc_path: {}\n", p.display()))
        .unwrap_or_default();
    let skills_block = if ctx.skills.is_empty() {
        String::new()
    } else {
        let mut lines = String::from("- skills:\n");
        for s in &ctx.skills {
            lines.push_str(&format!("  - {} at {}\n", s.name, s.path));
        }
        lines
    };
    let mcp_block = if ctx.mcp_servers.is_empty() {
        String::new()
    } else {
        let mut lines = String::from("- mcp_servers:\n");
        for s in &ctx.mcp_servers {
            lines.push_str(&format!(
                "  - {} ({} transport, runtime: {})\n",
                s.name, s.transport, s.runtime_server_name
            ));
        }
        lines
    };
    let agents_block = if ctx.agents.is_empty() {
        String::new()
    } else {
        let mut lines = String::from("- agent_presets:\n");
        for a in &ctx.agents {
            lines.push_str(&format!("  - {} at {}\n", a.name, a.path));
        }
        lines
    };
    let resources_block = if ctx.resources.is_empty() {
        String::new()
    } else {
        let mut lines = String::from("- resources:\n");
        for r in &ctx.resources {
            lines.push_str(&format!("  - {} at {}\n", r.name, r.path));
        }
        lines
    };
    match skill_name {
        Some(skill) => format!(
            "用户本轮明确 mention 了插件技能（#Plugin:{{{plugin_id}:{skill}}}）。\n\
             - plugin_id: {plugin_id}\n- plugin_name: {}\n- plugin_path: {}\n{doc_line}\
             - skill_name: {skill}\n\
             本轮应专注使用该插件的该技能，如需要完整说明请读取对应 SKILL.md。",
            ctx.name,
            ctx.path.display(),
        ),
        None => format!(
            "用户本轮明确 mention 了插件（#Plugin:{{{plugin_id}}}）。\n\
             - plugin_id: {plugin_id}\n- plugin_name: {}\n- plugin_path: {}\n{doc_line}\
             {skills_block}{mcp_block}{agents_block}{resources_block}\
             本轮应专注使用该插件提供的能力，请先阅读插件文档，再读取对应 SKILL.md 获取完整指令。",
            ctx.name,
            ctx.path.display(),
        ),
    }
}
