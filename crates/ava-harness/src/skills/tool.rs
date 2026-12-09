//! `tool` — 技能工具面。
//!
//! 工具面只暴露**一个** `Skill` 工具（`SKILL_TOOL_NAME = 'Skill'`）：会话开始时
//! 把技能目录（name + description）注入系统提示（渐进式披露）；模型在需要时调用
//! `Skill` 工具按名执行技能。完整指令按需展开：
//! - frontmatter `context: fork` → 派生子 agent 在隔离上下文执行。
//! - 否则默认 inline → 把技能指令展开返回（由主循环注入上下文）。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::host::{SubAgentHost, SubAgentOptions};
use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;

use crate::skills::manager::SkillLoader;
use crate::skills::model::SkillContext;

/// `allowed` 门控类型：`None` = 不限制；`Some(Arc<dyn Fn() -> HashSet<String>>)` =
/// 每次调用实时咨询（使 Settings 的禁用立即生效）。
pub type AllowGate = Option<Arc<dyn Fn() -> HashSet<String> + Send + Sync>>;

/// 技能工具名。
pub const SKILL_TOOL_NAME: &str = "Skill";

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// `Skill` 工具 — 按名执行技能。
///
/// - `skill`：技能名。
/// - `args`：可选参数（追加到指令后）。
///
/// 执行方式：
/// - frontmatter `context: fork` → 派生子 agent 在隔离上下文执行。
/// - 否则默认 inline → 返回技能指令文本（由主循环注入上下文）。
pub struct SkillTool {
    loader: Arc<Mutex<SkillLoader>>,
    allowed: AllowGate,
    host: Option<Arc<dyn SubAgentHost>>,
}

impl SkillTool {
    pub fn new(loader: Arc<Mutex<SkillLoader>>, allowed: AllowGate, host: Option<Arc<dyn SubAgentHost>>) -> Self {
        Self { loader, allowed, host }
    }

    /// 门控 + 解析：技能存在且未被禁用返回 `Ok(None)`，否则 `Ok(Some(error 结果))`
    /// （unknown/禁用对模型统一表现为带 available 列表的业务错误，非执行失败）。
    fn resolve(
        loader: &Mutex<SkillLoader>,
        allowed: &AllowGate,
        name: &str,
    ) -> Result<Option<Value>, String> {
        let gate_now = allowed.as_ref().map(|g| g());
        let gate = gate_now.as_ref();
        let mut loader = loader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if loader.get(name).is_none() {
            loader.rescan();
        }
        let skill = loader.get(name);
        let allowed_ok = match gate {
            Some(a) => a.contains(name),
            None => true,
        };
        if skill.is_none() || !allowed_ok {
            let available: Vec<String> = loader
                .names()
                .into_iter()
                .filter(|n| gate.map(|a| a.contains(n)).unwrap_or(true))
                .collect();
            return Ok(Some(json!({ "error": format!("unknown skill: {name}"), "available": available })));
        }
        Ok(None)
    }
}

impl AgentTool for SkillTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: SKILL_TOOL_NAME.into(),
            description: Some(
                "Execute a skill within the main conversation.\n\n\
                 When a skill from the catalog is relevant to the current task, invoke it by name. \
                 Skills with context: fork run in an isolated sub-agent and return their result."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "skill": { "type": "string", "description": "The skill name." },
                    "args": { "type": "string", "description": "Optional arguments for the skill." }
                },
                "required": ["skill"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: true, category: "skills".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let loader = Arc::clone(&self.loader);
        let allowed = self.allowed.clone();
        let host = self.host.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let name = arguments
                .get("skill")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolFailure::message("Skill: missing 'skill'"))?
                .trim()
                .trim_start_matches('/')
                .to_string();
            let args = arguments.get("args").and_then(Value::as_str).unwrap_or("");

            if let Some(err) = SkillTool::resolve(&loader, &allowed, &name)
                .map_err(ToolFailure::message)?
            {
                return Ok(native_result(err));
            }

            let skill = {
                let loader = loader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                loader
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| ToolFailure::message(format!("unknown skill: {name}")))?
            };

            // 追加参数到指令。
            let mut instructions = skill.instructions.clone();
            if !args.trim().is_empty() {
                instructions.push_str("\n\nArguments:\n");
                instructions.push_str(args);
            }

            // fork 执行：派生子 agent。
            // 取消与子 agent 运行竞争：取消即中止等待（子 agent future 随之丢弃）。
            if skill.context == SkillContext::Fork {
                let host = host
                    .as_ref()
                    .ok_or_else(|| ToolFailure::message("Skill: fork execution requires a sub-agent host"))?;
                let opts = SubAgentOptions {
                    agent_type: Some(name.clone()),
                    ..Default::default()
                };
                let result = tokio::select! {
                    _ = cancel.cancelled() => {
                        return Ok(native_result(json!({
                            "cancelled": true,
                            "commandName": name,
                            "status": "forked",
                        })));
                    }
                    r = host.run_simple(&instructions, opts) => {
                        r.map_err(ToolFailure::message)?
                    }
                };
                if result.kind == "dead" {
                    return Ok(native_result(
                        json!({ "success": false, "commandName": name, "status": "forked", "result": result.output }),
                    ));
                }
                return Ok(native_result(json!({
                    "success": true,
                    "commandName": name,
                    "status": "forked",
                    "result": result.output,
                    "model": result.model,
                    "tokenCount": result.token_count,
                })));
            }

            // inline：返回指令文本。
            Ok(native_result(json!({
                "success": true,
                "commandName": name,
                "status": "inline",
                "instructions": instructions,
                "allowedTools": skill.allowed_tools,
                "resourcesPath": skill.path,
            })))
        })
    }
}

/// 聚合技能工具：`Skill` 执行 + `DiscoverSkills` 检索（默认工具面）。
pub fn skill_tools(
    loader: Arc<Mutex<SkillLoader>>,
    allowed: AllowGate,
    host: Option<Arc<dyn SubAgentHost>>,
) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(SkillTool::new(loader.clone(), allowed.clone(), host)),
        Arc::new(DiscoverSkillsTool::new(loader, allowed)),
    ]
}

/// `DiscoverSkills` 工具名。
pub const DISCOVER_SKILLS_TOOL_NAME: &str = "DiscoverSkills";

/// `DiscoverSkills` 工具 — 按任务描述检索技能。
///
/// 被动只读检索（模型主动调用，结果仅数行）：与自动注入（skill_search 模块，
/// 默认开）不同，常驻默认工具面、不受 `skill_search_enabled` 控制——编译期
/// rollout 概念不移植（对齐方案 §6 不移植清单），ava 运行期开关语义落在注入侧。
/// 禁用技能经 gate 过滤，与
/// `Skill` 工具 / 目录注入同语义。
pub struct DiscoverSkillsTool {
    loader: Arc<Mutex<SkillLoader>>,
    allowed: AllowGate,
}

impl DiscoverSkillsTool {
    pub fn new(loader: Arc<Mutex<SkillLoader>>, allowed: AllowGate) -> Self {
        Self { loader, allowed }
    }
}

impl AgentTool for DiscoverSkillsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: DISCOVER_SKILLS_TOOL_NAME.into(),
            description: Some(
                "Search for relevant skills by describing what you want to do".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "Description of what you want to do. Be specific — e.g. \"deploy a Next.js app to Cloudflare Workers\" rather than just \"deploy\"."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of results to return (default: 5)"
                    }
                },
                "required": ["description"],
                "additionalProperties": false
            }),
        }
    }

    fn prompt_snippet(&self) -> Option<String> {
        Some("Search for relevant skills by describing what you want to do".into())
    }

    /// mid-task pivot 引导文案。
    fn prompt_guidelines(&self) -> Vec<String> {
        vec![
            "Relevant skills are automatically surfaced each turn as \"Skills relevant to your task:\" reminders. If you're about to do something those don't cover — a mid-task pivot, an unusual workflow, a multi-step plan — call DiscoverSkills with a specific description of what you're doing. Skills already visible or loaded are filtered automatically. Skip this if the surfaced skills already cover your next action."
                .into(),
        ]
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "skills".into() }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let loader = Arc::clone(&self.loader);
        let allowed = self.allowed.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let description = arguments
                .get("description")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolFailure::message("DiscoverSkills: missing 'description'"))?
                .trim()
                .to_string();
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(crate::skills::DEFAULT_SEARCH_LIMIT);

            // 锁内建索引后立即释放（gate 闭包内部会再取同一把锁，不可重入）。
            // 索引为空时重扫一次（rescan-on-miss：会话中新建的技能立即可检索）。
            let index = {
                let mut loader =
                    loader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let index = loader.search_index();
                if index.is_empty() {
                    loader.rescan();
                    loader.search_index()
                } else {
                    index
                }
            };
            let mut results = crate::skills::search_skills(&description, &index, limit);
            drop(index);
            // 禁用技能不出现（与 Skill 工具 / 目录注入实时门控同语义）。
            if let Some(gate) = &allowed {
                let allow = gate();
                results.retain(|r| allow.contains(&r.name));
            }

            let count = results.len();
            let details = json!({
                "results": results
                    .iter()
                    .map(|r| json!({ "name": r.name, "description": r.description, "score": r.score }))
                    .collect::<Vec<_>>(),
                "count": count,
            });
            // 渲染为编号文本列表（name + score + description）。
            let content = if count == 0 {
                "No matching skills found for that description.".to_string()
            } else {
                let lines: Vec<String> = results
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        format!("{}. **{}** (score: {:.2})\n   {}", i + 1, r.name, r.score, r.description)
                    })
                    .collect();
                format!("Found {count} relevant skill(s):\n\n{}", lines.join("\n\n"))
            };
            Ok(AgentToolResult {
                content: vec![ContentBlock::Text { text: content }],
                details,
                terminate: false,
                added_tool_names: Vec::new(),
            })
        })
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
