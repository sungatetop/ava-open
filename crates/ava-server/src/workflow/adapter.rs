//! ava-workflow `AgentRunner` 端口适配：把 server 的 `SubAgentHost`（子代理宿主）
//! 桥接到 ava-workflow。
//!
//! 字段一一映射（见设计文档 §6）：`AgentRunParams → SubAgentOptions`、
//! `SubAgentResult → AgentRunResult`、`SubAgentProgressFn → on_progress`。
//!
//! 权限语义：子智能体以受信隔离运行（`SubAgentPermission::Trusted` → 工厂回退
//! `AllowAllPermissionEngine` + `DenyApprover`），保证无人值守工作流不会因等待
//! 交互审批而挂起。
//!
//! 工具集语义：步骤未显式指定 `agent_type` 时缺省 `worker`（全量工具）——工作流
//! 子智能体无人值守且受信隔离，需要只读的步骤显式声明 `agent_type: "explore"`。
//!
//! 结构化输出：`params.structured_output` 有值时要求子智能体给出 JSON 对象
//! （`SubAgentResult.structured`），否则记 `Dead(no-structured-output)`——引擎据此
//! 在组内降级 Null / 顶层失败整 run。加固链路自含于 workflow 模块（对 orchestration
//! 零引用，见设计 `docs/ava-server/modules/workflow/ava-workflow-engine-design.md` §2）：
//! 1. 契约注入——把 schema 字段声明编译为输出契约追加进子代理 prompt；
//! 2. 字段校验——按 schema 对提取结果做存在性/基本类型校验，失败记
//!    `Dead(invalid-structured-output)`。

use std::sync::Arc;

use serde_json::Value;

use ava_harness::agents::{SubAgentHost, SubAgentOptions, SubAgentPermission, SubAgentProgressFn};
use ava_workflow::{
    AgentProgress, AgentRunCtx, AgentRunParams, AgentRunResult, AgentRunner, BoxFuture, DeadReason,
};

/// 把 `structured_output` JSON Schema 编译为输出契约文本（自含于 workflow 模块）。
///
/// 有 `properties` 时逐字段列清单（类型 + 是否必填）；无字段声明时退化为泛化的
/// fenced-JSON 要求。仅作用于提示词引导，不参与强制校验（校验见
/// [`validate_structured_fields`]）。
fn structured_output_contract(schema: &Value) -> String {
    let generic =
        "最终回复必须以 ```json 代码块输出一个 JSON 对象，不要输出其他说明文字。".to_string();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return generic;
    };
    if props.is_empty() {
        return generic;
    }
    let required: &[Value] = schema
        .get("required")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut lines =
        vec!["最终回复必须以 ```json 代码块输出一个 JSON 对象，包含以下字段：".to_string()];
    for (name, spec) in props {
        let ty = spec.get("type").and_then(Value::as_str).unwrap_or("any");
        let req = if required.iter().any(|r| r.as_str() == Some(name)) {
            "必填"
        } else {
            "可选"
        };
        lines.push(format!("- {name}（{ty}，{req}）"));
    }
    lines.push("不要在 JSON 对象之外输出其他说明文字。".to_string());
    lines.join("\n")
}

/// JSON 值是否匹配 schema 的基本类型声明（未知类型声明不校验）。
fn json_type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "string" => value.is_string(),
        "number" => value.is_number(),
        // JSON 数字无整型之分：按无小数部分宽容判定。
        "integer" => {
            value.is_number()
                && value
                    .as_f64()
                    .is_some_and(|f| f.fract() == 0.0 && f.is_finite())
        }
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => true,
    }
}

/// 按 `structured_output` 声明对提取结果做字段级校验（存在性/基本类型）。
///
/// 校验自含于 workflow 模块（与 orchestration 的 `output_check` 无任何共享）：
/// required 字段必须存在；已声明 `type` 的字段做基本类型匹配。
/// `properties` 缺失或为空时仅要求顶层为 JSON 对象。
fn validate_structured_fields(schema: &Value, value: &Value) -> Result<(), String> {
    if !value.is_object() {
        return Err(format!("structured output is not a JSON object: {value}"));
    }
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Ok(());
    };
    if props.is_empty() {
        return Ok(());
    }
    let required = schema.get("required").and_then(Value::as_array);
    for (name, spec) in props {
        match value.get(name) {
            None => {
                let missing = required.is_some_and(|r| r.iter().any(|v| v.as_str() == Some(name)));
                if missing {
                    return Err(format!("structured output missing required field `{name}`"));
                }
            }
            Some(field) => {
                if let Some(ty) = spec.get("type").and_then(Value::as_str) {
                    if !json_type_matches(ty, field) {
                        return Err(format!("field `{name}` expected type {ty}, got {field}"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// `SubAgentHost → AgentRunner` 适配器。
pub struct HostAgentRunner {
    host: Arc<dyn SubAgentHost>,
}

impl HostAgentRunner {
    pub fn new(host: Arc<dyn SubAgentHost>) -> Self {
        Self { host }
    }
}

impl AgentRunner for HostAgentRunner {
    fn run_agent<'a>(
        &'a self,
        params: &'a AgentRunParams,
        ctx: AgentRunCtx,
    ) -> BoxFuture<'a, AgentRunResult> {
        Box::pin(async move {
            // 契约注入（P1-1）：把 structured_output 字段声明编译进 prompt，
            // 提高一次提取通过率（无 schema 时 prompt 原样透传）。
            let prompt_with_contract;
            let prompt: &str = match &params.structured_output {
                Some(schema) => {
                    prompt_with_contract = format!(
                        "{}\n\n{}",
                        params.prompt,
                        structured_output_contract(schema)
                    );
                    &prompt_with_contract
                }
                None => params.prompt.as_str(),
            };
            let options = SubAgentOptions {
                agent_type: Some(
                    params
                        .agent_type
                        .clone()
                        .unwrap_or_else(|| "worker".to_string()),
                ),
                model: params.model.clone(),
                max_tokens: params.max_tokens,
                max_turns: params.max_turns,
                structured_output: params.structured_output.is_some(),
                isolation: params.isolation.clone(),
                permission: SubAgentPermission::Trusted,
                ..SubAgentOptions::default()
            };
            let on_progress: Option<SubAgentProgressFn> = ctx.on_progress.map(|forward| {
                Box::new(move |progress: ava_harness::agents::SubAgentProgress| {
                    forward(AgentProgress {
                        token_count: u64::from(progress.tokens),
                        tool_count: progress.tool_count,
                        last_tool: progress.last_tool,
                    });
                }) as SubAgentProgressFn
            });
            let result = self.host.run(prompt, options, on_progress).await;
            match result {
                Ok(result) if result.kind == "dead" => AgentRunResult::Dead {
                    reason: DeadReason::Unknown,
                    detail: Some(result.output),
                },
                Ok(result) => {
                    let output = match result.structured {
                        Some(value) => {
                            // 字段校验（P1-1）：按 schema 声明做存在性/基本类型校验，
                            // 失败记 Dead（引擎按既有语义降级 / 重试）。
                            if let Some(schema) = &params.structured_output {
                                if let Err(detail) = validate_structured_fields(schema, &value) {
                                    return AgentRunResult::Dead {
                                        reason: DeadReason::InvalidStructuredOutput,
                                        detail: Some(detail),
                                    };
                                }
                            }
                            value
                        }
                        None => {
                            if params.structured_output.is_some() {
                                return AgentRunResult::Dead {
                                    reason: DeadReason::NoStructuredOutput,
                                    detail: Some(result.output),
                                };
                            }
                            Value::String(result.output)
                        }
                    };
                    AgentRunResult::Ok {
                        output,
                        output_tokens: u64::from(result.output_tokens),
                        token_count: u64::from(result.token_count),
                        tool_count: result.tool_count,
                        model: result.model,
                    }
                }
                Err(error) => {
                    // 取消引发的中止视为跳过：引擎丢弃结果且不记 journal。
                    if ctx.token.is_cancelled() {
                        AgentRunResult::Skipped
                    } else {
                        AgentRunResult::Dead {
                            reason: DeadReason::RunnerThrew,
                            detail: Some(error),
                        }
                    }
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "adapter_tests.rs"]
mod tests;
