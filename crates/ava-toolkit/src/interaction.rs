//! `AskUserQuestion` 工具 — 向用户提问以澄清意图 / 收集结构化信息 / 确认复杂操作。
//!
//! 真实交互由引擎/业务层
//! 在 `handle_tool_calls` 中对 `AskUserQuestion` 走专用分支（绕过 `_authorize`），
//! 调用注入的 `QuestionAsker` 端口。本实现作为 schema 载体 + 安全兜底：若已注入
//! asker 则转发提问，否则返回「不可用」。
//!
//! 原生 [`AgentTool`] 形态（批次 A，T5 退役评估）：取消为入口检查，执行体
//! 收口为 `run_ask` 自由函数（错误保持 `String`，统一 `map_err(ToolFailure::message)`）。

use std::sync::Arc;

use async_trait::async_trait;
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

/// 提问回调（业务层可注入，例如经 GUI 弹窗/表单展示）。
#[async_trait]
pub trait QuestionAsk: Send + Sync {
    async fn ask(&self, message: &str, schema: &Value) -> String;
}

pub struct AskUserQuestion {
    /// 可选提问回调；为 None 时返回「不可用」。
    asker: Option<Arc<dyn QuestionAsk>>,
}

impl AskUserQuestion {
    pub fn new() -> Self {
        Self { asker: None }
    }

    pub fn with_asker(asker: Arc<dyn QuestionAsk>) -> Self {
        Self { asker: Some(asker) }
    }
}

impl Default for AskUserQuestion {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTool for AskUserQuestion {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "AskUserQuestion".into(),
            description: Some(
                "Ask the user a question to clarify their intent, gather structured information, \
                 or confirm a complex operation before proceeding. The `schema` describes a form \
                 with `type` = \"form\" and fields, each field being one of: text | number | \
                 email | password | textarea | select | checkbox | radio | file | file-upload | \
                 static-text. Example schema: {\"type\": \"form\", \"title\": \"...\", \
                 \"description\": \"...\", \"submit_label\": \"...\", \"fields\": [{ \"name\": \
                 \"...\", \"label\": \"...\", \"type\": \"text\", \"required\": true }]}."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string", "description": "The question to ask the user." },
                    "schema": {
                        "type": "object",
                        "description": "Optional form schema describing structured fields to collect."
                    }
                },
                "required": ["message", "schema"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "interaction".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let asker = self.asker.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(finalize(json!({ "cancelled": true })));
            }
            let value = run_ask(asker, arguments).await.map_err(ToolFailure::message)?;
            Ok(finalize(value))
        })
    }
}

/// AskUserQuestion 执行体（错误保持 `String`，由 execute 统一映射）。
async fn run_ask(asker: Option<Arc<dyn QuestionAsk>>, arguments: Value) -> Result<Value, String> {
    let (message, schema) = validate_ask_user_question_args(&arguments)?;

    let Some(asker) = asker else {
        return Ok(json!({
            "answer": "",
            "error": "asking isn't available in this surface"
        }));
    };
    let answer = asker.ask(&message, &schema).await;
    Ok(json!({ "answer": answer }))
}

/// 校验 `AskUserQuestion` 参数，返回 `(message, schema)`。
///
/// 校验规则：`message` 必须为非空字符串、`schema`
/// 必须为对象，并对表单字段做逐项约束（name 唯一、type 白名单、select/radio 需
/// options、required 为 bool 等）。校验失败返回带编号列表与示例的错误字符串。
pub fn validate_ask_user_question_args(args: &Value) -> Result<(String, Value), String> {
    const VALID_FIELD_TYPES: &[&str] = &[
        "text",
        "number",
        "email",
        "password",
        "textarea",
        "select",
        "checkbox",
        "radio",
        "file",
        "file-upload",
        "static-text",
    ];

    let mut errors: Vec<String> = Vec::new();

    // ---- message：必填非空字符串 ----
    match args.get("message").and_then(Value::as_str) {
        Some(msg) if !msg.trim().is_empty() => {}
        _ => errors.push("message: must be a non-empty string".into()),
    }

    // ---- schema：必填对象 ----
    // 错误信息携带实际类型与截断后的值预览，
    // 便于 LLM 定位问题并在下一次 tool call 重新生成合法 schema。
    let Some(schema_obj) = args.get("schema").and_then(Value::as_object) else {
        let schema_val = args.get("schema");
        let type_name = match schema_val {
            None => "missing",
            Some(v) if v.is_object() => "object",
            Some(v) if v.is_array() => "array",
            Some(v) if v.is_string() => "string",
            Some(v) if v.is_number() => "number",
            Some(v) if v.is_boolean() => "boolean",
            Some(_) => "null",
        };
        let preview = schema_val
            .map(|v| {
                let s = v.to_string();
                if s.chars().count() <= 120 {
                    s
                } else {
                    format!("{}...", s.chars().take(120).collect::<String>())
                }
            })
            .unwrap_or_default();
        errors.push(format!(
            "schema 类型错误：期望 object，实际为 {type_name}（值：{preview}）。\
             请把 schema 直接作为 JSON 对象传入（不要编码成 JSON 字符串），并确保对象完整闭合。"
        ));
        return Err(format_invalid(errors));
    };

    // ---- 顶层 type 建议（不强卡，仅提示） ----
    let top_type = schema_obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if top_type.is_empty() {
        errors.push("schema 缺少顶层字段 `type`：对于表单请设置 `\"type\": \"form\"`。".into());
    }
    if !schema_obj.contains_key("title") && matches!(top_type.as_str(), "form" | "card") {
        errors.push("建议：schema 作为表单/卡片时请提供顶层字段 `title` 显示标题。".into());
    }

    // ---- fields / children（两种命名都接受） ----
    let fields_val = schema_obj.get("fields").or_else(|| schema_obj.get("children"));
    let fields_arr: Vec<&Value> = match fields_val {
        None => {
            errors.push("schema 缺少字段列表：顶层需有 `fields` 数组（元素为每个表单项）。".into());
            vec![]
        }
        Some(v) if !v.is_array() => {
            errors.push("schema 的 `fields` 类型错误：期望 array。".into());
            vec![]
        }
        Some(v) => v.as_array().map(|a| a.iter().collect()).unwrap_or_default(),
    };

    if fields_arr.is_empty() && matches!(top_type.as_str(), "form" | "card" | "") {
        errors.push("schema 的 `fields` 为空：表单至少要有一个字段，否则没有可交互的内容。".into());
    }

    let mut seen_names: Vec<&str> = Vec::new();
    for (i, field_val) in fields_arr.iter().enumerate() {
        let Some(field_obj) = field_val.as_object() else {
            errors.push(format!("fields[{i}] 类型错误：期望 object。"));
            continue;
        };

        // name：必填、非空、唯一
        let name = field_obj.get("name").and_then(Value::as_str);
        match name {
            None => errors.push(format!("fields[{i}] 缺少必填字段 `name`：每个字段必须有唯一字符串 key 作为表单数据名。")),
            Some(n) if n.trim().is_empty() => {
                errors.push(format!("fields[{i}] 的 `name` 为空字符串：必须填非空的字段名。"))
            }
            Some(n) if seen_names.contains(&n) => {
                errors.push(format!("fields[{i}] 的 `name`='{n}' 重复：字段名必须互不相同。"))
            }
            _ => {
                if let Some(n) = name {
                    seen_names.push(n);
                }
            }
        }

        // type：必填且在白名单
        let ftype = field_obj.get("type").and_then(Value::as_str);
        match ftype {
            None => errors.push(format!(
                "fields[{i}] 缺少必填字段 `type`：需为以下之一：{}。",
                VALID_FIELD_TYPES.join(", ")
            )),
            Some(t) if !VALID_FIELD_TYPES.contains(&t) => errors.push(format!(
                "fields[{i}] 的 `type`='{t}' 不在支持列表：支持类型为 {}。",
                VALID_FIELD_TYPES.join(", ")
            )),
            _ => {}
        }

        // label：建议提供
        if !field_obj.contains_key("label") {
            if let Some(n) = name {
                errors.push(format!("建议：fields[{i}] (`name`='{n}') 提供 `label` 作为用户可见的显示文字。"));
            }
        }

        // options：select / radio / checkbox(带 options 多选) 必须有
        let needs_options = matches!(ftype, Some("select") | Some("radio"))
            || (matches!(ftype, Some("checkbox")) && field_obj.get("options").is_some());
        if needs_options {
            match field_obj.get("options") {
                None => errors.push(format!(
                    "fields[{i}] 为 `type`='{}'，必须提供 `options` 数组：形如 [{{\"label\":\"显示文本\",\"value\":\"提交值\"}},...]。",
                    ftype.unwrap_or("?")
                )),
                Some(v) if !v.is_array() => errors.push(format!(
                    "fields[{i}] 的 `options` 类型错误：期望 array。"
                )),
                Some(v) if v.as_array().map(std::vec::Vec::is_empty).unwrap_or(true) => {
                    errors.push(format!("fields[{i}] 的 `options` 为空数组：至少要提供一个可选项。"));
                }
                Some(v) => {
                    let opts = v.as_array();
                    for (j, opt) in opts.into_iter().flatten().enumerate() {
                        match opt {
                            Value::Object(o) => {
                                if !o.contains_key("value") && !o.contains_key("label") {
                                    errors.push(format!(
                                        "fields[{i}].options[{j}] 无效：option 至少要有 `label` 或 `value` 其中之一。"
                                    ));
                                }
                            }
                            Value::String(_) | Value::Number(_) | Value::Bool(_) => {}
                            _ => errors.push(format!(
                                "fields[{i}].options[{j}] 类型错误：期望 object/string/number/bool。"
                            )),
                        }
                    }
                }
            }
        }

        // checkbox 单值：必须有 label
        if matches!(ftype, Some("checkbox"))
            && !field_obj.contains_key("options")
            && name.is_some()
            && !field_obj.contains_key("label")
        {
            errors.push(format!("fields[{i}] 是单值 checkbox 但缺少 `label`：需提供显示文字。"));
        }

        // required：必须是 bool
        if let Some(req_val) = field_obj.get("required") {
            if !req_val.is_boolean() {
                errors.push(format!("fields[{i}] 的 `required` 类型错误：期望 boolean true/false。"));
            }
        }

        // file / file-upload：multiple 建议是 bool（容忍字符串 "true"/"false"）
        if matches!(ftype, Some("file") | Some("file-upload")) {
            if let Some(mul) = field_obj.get("multiple") {
                if !mul.is_boolean() && mul.as_str() != Some("true") && mul.as_str() != Some("false") {
                    errors.push(format!("fields[{i}] 的 `multiple` 类型错误：期望 boolean。"));
                }
            }
        }
    }

    if !errors.is_empty() {
        return Err(format_invalid(errors));
    }

    let message = args.get("message").and_then(Value::as_str).unwrap_or_default().to_string();
    let schema = args.get("schema").cloned().unwrap_or(Value::Null);
    Ok((message, schema))
}

fn format_invalid(errors: Vec<String>) -> String {
    let joined = errors
        .iter()
        .enumerate()
        .map(|(i, e)| format!("  {}. {}", i + 1, e))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "AskUserQuestion 参数不合法，请按照以下说明修正后重试：\n{joined}\n\n期望的完整结构示例：\n\
         {{\n  \"message\": \"说明文字\",\n  \"schema\": {{\n    \"type\": \"form\",\n    \"title\": \"表单标题\",\n    \"description\": \"可选说明\",\n    \"submit_label\": \"开始\",\n    \"fields\": [\n      {{ \"name\": \"goal\", \"label\": \"目标\", \"type\": \"select\", \"required\": true, \"options\": [{{\"label\":\"A\",\"value\":\"a\"}}] }}\n    ]\n  }}\n}}"
    )
}

#[cfg(test)]
#[path = "interaction_tests.rs"]
mod tests;
