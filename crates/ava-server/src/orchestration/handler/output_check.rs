//! 结构化输出类型校验与失败编排决策器。
//!
//! 对齐 Dify agent_v2：`output_adapter` 的逐输出类型归一化（type_check）与
//! `output_failure_orchestrator` 的纯决策引擎（RETRY 预算取 max + 终态合并
//! 优先级 FAIL_BRANCH > STOP > USE_DEFAULT）。LLM 与 Agent 节点共用。

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::orchestration::model::{DeclaredOutputDef, OutputFailureAction, OutputVarType};

/// 单个失败输出（决策器输入）。
#[derive(Debug, Clone, PartialEq)]
pub struct OutputFailure {
    pub name: String,
    pub reason: String,
}

/// 逐输出类型校验：值与声明类型匹配返回 Ok，否则 Err(原因)。
pub fn type_check(value: &Value, out_type: OutputVarType) -> Result<(), String> {
    let ok = match out_type {
        OutputVarType::String => value.is_string(),
        OutputVarType::Number => value.is_number(),
        OutputVarType::Boolean => value.is_boolean(),
        OutputVarType::Object => value.is_object(),
        OutputVarType::Array => value.is_array(),
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "期望 {}，实际 {}",
            type_name(out_type),
            short_kind(value)
        ))
    }
}

fn type_name(t: OutputVarType) -> &'static str {
    match t {
        OutputVarType::String => "string",
        OutputVarType::Number => "number",
        OutputVarType::Boolean => "boolean",
        OutputVarType::Object => "object",
        OutputVarType::Array => "array",
    }
}

/// 值类型简述（错误信息用，长字符串截断）。
fn short_kind(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => format!("boolean({b})"),
        Value::Number(n) => format!("number({n})"),
        Value::String(s) => {
            let head: String = s.chars().take(40).collect();
            format!("string(\"{head}\")")
        }
        Value::Array(a) => format!("array(len={})", a.len()),
        Value::Object(_) => "object".into(),
    }
}

/// 全量校验声明输出：返回 `(成功输出, 失败列表)`。
///
/// - 缺 key / null：必填计为失败；非必填透明省略（不进 outputs）。
/// - 类型不符：计为失败（原因含期望与实际类型）。
pub fn check_declared_outputs(
    decls: &[DeclaredOutputDef],
    payload: &Value,
) -> (Map<String, Value>, Vec<OutputFailure>) {
    let obj = payload.as_object().cloned().unwrap_or_default();
    let mut ok = Map::new();
    let mut failures = Vec::new();
    for d in decls {
        match obj.get(&d.name) {
            None | Some(Value::Null) => {
                if d.required {
                    failures.push(OutputFailure {
                        name: d.name.clone(),
                        reason: "必填输出缺失".into(),
                    });
                }
            }
            Some(v) => match type_check(v, d.out_type) {
                Ok(()) => {
                    ok.insert(d.name.clone(), v.clone());
                }
                Err(reason) => failures.push(OutputFailure {
                    name: d.name.clone(),
                    reason,
                }),
            },
        }
    }
    (ok, failures)
}

/// 声明 → JSON Schema 对象（供 Agent 最终输出工具参数 schema 与 LLM prompt
/// 指令复用）。
pub fn declared_outputs_json_schema(decls: &[DeclaredOutputDef]) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for d in decls {
        let mut prop = Map::new();
        prop.insert("type".into(), json!(type_name(d.out_type)));
        if let Some(desc) = &d.description {
            prop.insert("description".into(), json!(desc));
        }
        props.insert(d.name.clone(), Value::Object(prop));
        if d.required {
            required.push(json!(d.name));
        }
    }
    json!({
        "type": "object",
        "properties": Value::Object(props),
        "required": required,
        "additionalProperties": false,
    })
}

/// 结构化输出契约指令（追加到有效系统提示词末尾）：schema 文本 + 仅输出一个
/// JSON 对象的硬性要求（LLM/Agent 节点共用）。
pub fn output_contract_instruction(decls: &[DeclaredOutputDef]) -> String {
    let schema = declared_outputs_json_schema(decls);
    format!(
        "# 输出契约\n\n最终回答必须且只能包含一个 JSON 对象（可置于 ```json 代码块内），\
         字段名与类型必须严格符合以下 schema，不得输出 JSON 之外的任何文字：\n\n```json\n{schema}\n```"
    )
}

/// 失败列表摘要（节点错误信息用）：`name(reason)` 顿号连接。
pub fn summarize_failures(failures: &[OutputFailure]) -> String {
    failures
        .iter()
        .map(|f| format!("{}({})", f.name, f.reason))
        .collect::<Vec<_>>()
        .join("、")
}

/// 从模型文本提取首个完整 JSON 对象。
///
/// 花括号栈扫描（字符串字面量内的花括号不计深度），容忍 ```json fenced block
/// 与前后叙述文本；扫描到第一个可解析为 object 的片段即返回。
pub fn extract_json_object(text: &str) -> Option<Value> {
    let chars: Vec<char> = text.chars().collect();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in chars.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *c == '\\' {
                escaped = true;
            } else if *c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let slice: String = chars[start..=i].iter().collect();
                    if let Ok(v) = serde_json::from_str::<Value>(&slice) {
                        if v.is_object() {
                            return Some(v);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// 失败编排终态决策（对齐 Dify `OutputFailureDecision`）。
#[derive(Debug, Clone, PartialEq)]
pub enum OutputDecision {
    /// 继续重试（下一次尝试序号，0 起计；调用方按整节点重跑语义执行）。
    Retry { next_attempt: u32 },
    /// 合并 default_value 后节点成功（失败输出名 → 默认值）。
    UseDefault(Vec<(String, Value)>),
    /// 节点失败（走既有 error 路由）。
    Stop,
    /// 节点失败并强制 fail 分支。
    FailBranch,
}

/// 失败编排决策（对齐 Dify `OutputFailureOrchestrator.decide`）：
///
/// - 任一失败输出 retry 预算未耗尽 → RETRY（预算取各失败输出 max）；
/// - 预算耗尽 → 按 FAIL_BRANCH > STOP > USE_DEFAULT 优先级合并为节点级终态；
///   USE_DEFAULT 时仅对声明 UseDefault 动作的输出合并 default_value。
///
/// 空失败列表返回 Stop（调用方保证非空；不 panic）。
pub fn decide_output_failures(
    decls: &[DeclaredOutputDef],
    failures: &[OutputFailure],
    current_attempt: u32,
) -> OutputDecision {
    if failures.is_empty() {
        return OutputDecision::Stop;
    }
    let by_name: HashMap<&str, &DeclaredOutputDef> =
        decls.iter().map(|d| (d.name.as_str(), d)).collect();
    // RETRY 预算取 max：任一输出预算未耗尽即整节点重试（Dify Stage 4 §7）。
    let retry_budget = failures
        .iter()
        .filter_map(|f| by_name.get(f.name.as_str()))
        .map(|d| {
            if d.failure.retry.enabled {
                d.failure.retry.max_retries
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0);
    if current_attempt < retry_budget {
        return OutputDecision::Retry {
            next_attempt: current_attempt + 1,
        };
    }
    // 终态合并优先级：FAIL_BRANCH(2) > STOP(1) > USE_DEFAULT(0)。
    let merged = failures
        .iter()
        .filter_map(|f| by_name.get(f.name.as_str()))
        .map(|d| match d.failure.on_failure {
            OutputFailureAction::UseDefault => 0u8,
            OutputFailureAction::Stop => 1,
            OutputFailureAction::FailBranch => 2,
        })
        .max()
        .unwrap_or(1);
    match merged {
        2 => OutputDecision::FailBranch,
        1 => OutputDecision::Stop,
        _ => {
            let defaults = failures
                .iter()
                .filter(|f| {
                    by_name
                        .get(f.name.as_str())
                        .is_some_and(|d| d.failure.on_failure == OutputFailureAction::UseDefault)
                })
                .filter_map(|f| {
                    by_name
                        .get(f.name.as_str())
                        .and_then(|d| d.failure.default_value.clone())
                        .map(|v| (f.name.clone(), v))
                })
                .collect();
            OutputDecision::UseDefault(defaults)
        }
    }
}

#[cfg(test)]
#[path = "output_check_tests.rs"]
mod tests;
