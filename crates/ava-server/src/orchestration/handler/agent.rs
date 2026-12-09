//! LLM / Agent 家族处理器（对齐 Dify LlmNode 与 AgentNode 的双节点设计）。
//!
//! - [`LlmHandler`]（Prompt+LLM）：单轮模型调用，工具全禁（对齐 Dify LlmNode
//!   `single completion` 语义）——纯生成节点；
//! - [`AgentHandler`]（Agent Loop）：经引擎回合执行，工具循环直至回合结束
//!   （对齐 Dify AgentNode 的 Agent 策略循环），可绑定智能体并收缩工具面。
//!
//! 两者共享：prompt 组装（显式变量引用优先，对齐 Dify 变量池语义）、连线覆盖
//! 合并（连线值 > config > 引擎默认）、流式回灌（journal + WS）。
//!
//! 参数合并端口（`agent_id`/`model_id`/`tools`/`mcp_servers`/`skills`/`params`）
//! 是参数覆盖通道，不进入提示词策略链（避免选择器配置值污染 prompt 上下文）。

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use tracing::info;

use super::output_check::{self, OutputDecision};
use super::{NodeContext, NodeHandler};
use crate::orchestration::executor::GraphExecutor;
use crate::orchestration::model::{
    AgentNodeConfig, AgentVariableSelector, DeclaredOutputDef, LlmNodeConfig, NodeLlmRequest,
    RunJournalEvent, UsageStats,
};
use crate::orchestration::strategy::InputProcessor;

// ---------------------------------------------------------------------------
// 连线覆盖辅助（连线值 > config > 引擎内置默认）
// ---------------------------------------------------------------------------

/// Agent 节点的参数覆盖端口（连线目标），不进入提示词策略链。
const OVERRIDE_PORTS: [&str; 6] = [
    "agent_id",
    "model_id",
    "tools",
    "mcp_servers",
    "skills",
    "params",
];

/// 复制输入并移除参数覆盖端口，得到供提示词策略链使用的纯数据输入
/// （避免覆盖端口连线值以「汇报」形式污染 prompt 上下文）。
fn filter_prompt_inputs(input_data: &Value) -> Value {
    let mut obj = match input_data.as_object() {
        Some(o) => o.clone(),
        None => return input_data.clone(),
    };
    if let Some(inputs) = obj.get_mut("inputs").and_then(Value::as_object_mut) {
        for p in OVERRIDE_PORTS {
            inputs.remove(p);
        }
    }
    Value::Object(obj)
}

/// 读取连线覆盖值。
///
/// 入边值 `inputs[port]` 按形状解包：
/// - 选择器输出 `{<port>: v, __matched_port}` → 取同名字段；
/// - assign 输出 `{value: v, __matched_port}` → 取 `value` 字段（运行期动态覆盖通道）；
/// - 其他（直连原始值/未知对象）→ 原样返回；
/// - 显式 null 视为未提供（回退 config）。
fn connected_value(input_data: &Value, port: &str) -> Option<Value> {
    let v = input_data.get("inputs")?.get(port)?;
    let inner = v.get(port).or_else(|| v.get("value")).unwrap_or(v);
    if inner.is_null() {
        None
    } else {
        Some(inner.clone())
    }
}

/// 字符串覆盖值（空串视为未提供）。
fn string_or_none(v: Value) -> Option<String> {
    v.as_str().map(String::from).filter(|s| !s.is_empty())
}

/// 列表覆盖值宽松解析：数组取字符串元素；字符串按逗号切分（兼容文本输入）。
fn as_string_list(v: Value) -> Option<Vec<String>> {
    let list: Vec<String> = match v {
        Value::Array(arr) => arr
            .into_iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        Value::String(s) => s.split(',').map(|p| p.trim().to_string()).collect(),
        _ => Vec::new(),
    };
    let list: Vec<String> = list.into_iter().filter(|s| !s.is_empty()).collect();
    (!list.is_empty()).then_some(list)
}

/// Prompt 组装（纯函数便于单测）：
///
/// - 模板含 `{{#node.var#}}` 或配置了显式变量选择器 → Dify 显式语义：
///   1. 显式选择器取值以 `{{variable}}` 命名占位符替换；
///   2. `{{#node.var#}}` 从变量池解析（未命中保留字面量）；
///   3. 结果为空时回退输入策略链（连线输入自动追加兜底）。
/// - 否则 → 输入策略链（隐式注入 → `{{key}}` 占位 → 自动追加）。
fn compose_agent_prompt(
    template: &str,
    variables: Option<&[AgentVariableSelector]>,
    pool: &std::collections::HashMap<String, Value>,
    input_data: &Value,
) -> String {
    let named_values: std::collections::HashMap<String, String> = variables
        .unwrap_or(&[])
        .iter()
        .filter_map(|sel| {
            super::super::template::resolve_graph_value(pool, &sel.value_selector.join(".")).map(
                |v| {
                    (
                        sel.variable.clone(),
                        match &v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        },
                    )
                },
            )
        })
        .collect();
    let has_explicit_refs =
        super::super::template::has_graph_refs(template) || !named_values.is_empty();

    if has_explicit_refs {
        let rendered = super::super::template::render_graph_template(
            &super::super::template::replace_named_placeholders(template, &named_values),
            pool,
        );
        if !rendered.trim().is_empty() {
            return rendered;
        }
    }

    // 旧策略链兜底（隐式注入 → 占位符 → 自动追加）。
    InputProcessor::new().process(template, &filter_prompt_inputs(input_data))
}

// ---------------------------------------------------------------------------
// 共享执行管道：单次 LLM 回合 + 流式回灌
// ---------------------------------------------------------------------------

/// 单次 LLM 回合 + 流式回灌（LLM/Agent/创作文本处理节点共用）。
///
/// 回合与事件回流并发：`select!` 在等待 LLM 结果的同时按到达顺序消费
/// delta/工具事件（journal + WS 保持真实时序）；回合结束后冲刷残留事件。
/// 返回 `(最终文本, 用量, 结构化输出 payload)`；payload 仅在请求携带
/// `output_tool`（Agent 节点工具化输出路径）且回合内调用过合成工具时非空。
pub(super) async fn run_llm_turn(
    executor: &GraphExecutor,
    node_id: &str,
    mut req: NodeLlmRequest,
) -> Result<(String, UsageStats, Option<Value>), String> {
    let (tool_tx, mut tool_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate::orchestration::turn::ToolCallTrace>();
    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    req.tool_events = Some(tool_tx);
    req.delta_events = Some(delta_tx);

    let llm_fut = executor.env.run_node_llm(req, executor.cancellation());
    tokio::pin!(llm_fut);
    let mut seq: u64 = 0;
    // 唯一出口 = select! 的 llm_fut 分支（携带结果 break）；事件分支消费后继续等待。
    let result = loop {
        tokio::select! {
            biased;
            res = &mut llm_fut => break res,
            Some(delta) = delta_rx.recv() => {
                seq += 1;
                forward_delta(executor, node_id, seq, &delta);
            }
            Some(trace) = tool_rx.recv() => {
                forward_tool_trace(executor, node_id, &trace);
            }
        }
    };
    // 回合已结束，通道 send 端随 req 释放；冲刷缓冲中的残留事件。
    while let Some(delta) = delta_rx.recv().await {
        seq += 1;
        forward_delta(executor, node_id, seq, &delta);
    }
    while let Some(trace) = tool_rx.recv().await {
        forward_tool_trace(executor, node_id, &trace);
    }

    result
}

/// LLM 输出对象构造（text/usage/__matched_port，纯函数便于单测）。
fn llm_output(text: String, usage: UsageStats) -> Value {
    serde_json::json!({
        "text": text,
        "usage": {
            "prompt_tokens": usage.prompt_tokens,
            "completion_tokens": usage.completion_tokens,
            "total_tokens": usage.total_tokens,
        },
        "__matched_port": "text"
    })
}

/// 结构化输出对象构造（在 llm_output 基础上增 `structured` 字段；`text` 保留
/// 模型原文，`structured` 仅含通过类型校验的声明字段）。
fn structured_output(
    structured: serde_json::Map<String, Value>,
    text: String,
    usage: UsageStats,
) -> Value {
    let mut out = llm_output(text, usage);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("structured".into(), Value::Object(structured));
    }
    out
}

/// 结构化输出来源（节点类型决定，对齐 Dify 两类节点的产出通道）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StructuredSource {
    /// LLM 节点：最终文本解析 JSON（prompt 契约指令，Dify LlmNode 同法）。
    Text,
    /// Agent 节点：合成输出工具 `SubmitOutput` 调用参数（工具化路径）。
    Tool,
}

/// 结构化输出管道（LLM/Agent 节点共用，对齐 Dify output_adapter +
/// OutputFailureOrchestrator）：按来源取得 payload → 逐输出 type_check →
/// 决策器。
///
/// RETRY = 整节点重跑（ava AgentLoop 无暂停重放原语，与 Dify 单次 backend run
/// 重放语义的差异已在模块文档声明）；USE_DEFAULT 合并默认值后成功；STOP /
/// FAIL_BRANCH 上抛错误（FAIL_BRANCH 由 executor 按「节点声明含 fail_branch
/// 输出」激活 fail-branch 端口路由）。
async fn run_structured_turn(
    executor: &GraphExecutor,
    node_id: &str,
    req: NodeLlmRequest,
    decls: &[DeclaredOutputDef],
    source: StructuredSource,
) -> Result<Value, String> {
    let mut attempt: u32 = 0;
    loop {
        let (text, usage, tool_payload) = run_llm_turn(executor, node_id, req.clone()).await?;
        // 根解析失败（LLM 文本无 JSON / Agent 未调用输出工具）视同全部声明
        // 输出失败，同样纳入失败编排（受重试预算与失败策略约束），与 Dify
        // 失败类型语义一致。
        let (ok, failures) = match source {
            StructuredSource::Text => match output_check::extract_json_object(&text) {
                Some(v) => {
                    let (ok, failures) = output_check::check_declared_outputs(decls, &v);
                    (Some(ok), failures)
                }
                None => (
                    None,
                    all_outputs_failed(decls, "模型回答未包含可解析的 JSON 对象"),
                ),
            },
            StructuredSource::Tool => match tool_payload {
                Some(v) => {
                    let (ok, failures) = output_check::check_declared_outputs(decls, &v);
                    (Some(ok), failures)
                }
                None => (
                    None,
                    all_outputs_failed(decls, "模型未通过 SubmitOutput 工具提交结构化输出"),
                ),
            },
        };
        if failures.is_empty() {
            return Ok(structured_output(ok.unwrap_or_default(), text, usage));
        }
        let summary = output_check::summarize_failures(&failures);
        match output_check::decide_output_failures(decls, &failures, attempt) {
            OutputDecision::Retry { next_attempt } => {
                info!(node_id = %node_id, attempt = next_attempt, "结构化输出校验失败，重试");
                attempt = next_attempt;
            }
            OutputDecision::UseDefault(defaults) => {
                let mut ok = ok.unwrap_or_default();
                for (name, v) in defaults {
                    ok.insert(name, v);
                }
                return Ok(structured_output(ok, text, usage));
            }
            OutputDecision::Stop => {
                return Err(format!(
                    "结构化输出校验失败（attempt={attempt}）：{summary}"
                ));
            }
            OutputDecision::FailBranch => {
                return Err(format!(
                    "[fail_branch] 结构化输出校验失败（attempt={attempt}）：{summary}"
                ));
            }
        }
    }
}

/// 全部声明输出计为失败（根解析失败场景的失败列表构造）。
fn all_outputs_failed(
    decls: &[DeclaredOutputDef],
    reason: &str,
) -> Vec<output_check::OutputFailure> {
    decls
        .iter()
        .map(|d| output_check::OutputFailure {
            name: d.name.clone(),
            reason: reason.into(),
        })
        .collect()
}

/// 节点流式增量回灌：journal 落盘 + WS 实时推送（select 分支与收尾冲刷共用）。
fn forward_delta(executor: &GraphExecutor, node_id: &str, seq: u64, delta: &str) {
    executor.append_journal(RunJournalEvent::AgentDelta {
        node_id: node_id.to_string(),
        seq,
        delta: delta.to_string(),
    });
    executor.emit_node_delta(node_id, seq, delta);
}

/// 节点工具轨迹回灌：journal 落盘 + WS 实时推送（select 分支与收尾冲刷共用）。
fn forward_tool_trace(
    executor: &GraphExecutor,
    node_id: &str,
    trace: &crate::orchestration::turn::ToolCallTrace,
) {
    executor.append_journal(RunJournalEvent::ToolCall {
        node_id: node_id.to_string(),
        ts: trace.ts.clone(),
        tool: trace.tool.clone(),
        phase: trace.phase.to_string(),
        status: trace.status.clone(),
    });
    executor.emit_node_tool_call(
        node_id,
        &trace.ts,
        &trace.tool,
        trace.phase,
        trace.status.as_deref(),
    );
}

/// 从输入合成节点基础请求字段（workspace/run_id/model/prompt 之外的公共壳）。
pub(super) async fn base_request(ctx: &NodeContext<'_>) -> Result<NodeLlmRequest, String> {
    let workspace = {
        let session = ctx.executor.session.lock().await;
        session.workspace_path.clone()
    };
    Ok(NodeLlmRequest {
        node_id: ctx.node_id.to_string(),
        workspace: std::path::PathBuf::from(workspace),
        run_id: ctx.executor.run_id().to_string(),
        ..Default::default()
    })
}

/// 变量池系统级图像收集（纯函数便于单测，对齐 Dify `sys.files` 语义）：
/// 扫描全部节点输出 map 的 `__images` 清单（仅 Start 节点产出），反序列化为
/// 聊天附件输入进入多模态通道；**不依赖连线**（系统级注入）。
fn collect_pool_images(
    pool: &std::collections::HashMap<String, Value>,
) -> Vec<crate::sessions::AttachmentInput> {
    pool.values()
        .filter_map(|v| v.get("__images"))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|item| {
            serde_json::from_value::<crate::sessions::AttachmentInput>(item.clone()).ok()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// LLM 节点（Prompt + 单轮模型调用，对齐 Dify LlmNode）
// ---------------------------------------------------------------------------

/// LLM 节点：prompt/system_prompt/变量选择器/模型/采样参数均在属性面板内嵌
/// 配置；执行 = 单轮模型调用（`tools: Some(vec![])` 全禁工具），无 Agent Loop。
pub(crate) struct LlmHandler;

impl NodeHandler for LlmHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input_data: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?.ok_or("LLM config missing")?;
            let config: LlmNodeConfig = serde_json::from_value(config_val)
                .map_err(|e| format!("Invalid LLM config: {e}"))?;

            let pool = ctx.pool().await;
            let prompt_template = config.prompt.clone().unwrap_or_default();
            let mut final_prompt = compose_agent_prompt(
                &prompt_template,
                config.variables.as_deref(),
                &pool,
                &input_data,
            );
            if final_prompt.trim().is_empty() {
                final_prompt = "请处理输入内容".to_string();
            }

            // 连线覆盖：model_id 端口（连线值 > config）；params 批量采样参数。
            let model_id = connected_value(&input_data, "model_id")
                .and_then(string_or_none)
                .or_else(|| config.model_id.clone());
            let params = connected_value(&input_data, "params");
            let temperature = params
                .as_ref()
                .and_then(|p| p.get("temperature"))
                .and_then(Value::as_f64)
                .map(|t| t as f32)
                .or(config.temperature);
            let max_tokens = params
                .as_ref()
                .and_then(|p| p.get("max_tokens"))
                .and_then(Value::as_i64)
                .map(|t| t as i32)
                .or(config.max_tokens);

            info!(
                node_id = %ctx.node_id,
                model = ?model_id,
                temperature = ?temperature,
                max_tokens = ?max_tokens,
                "Executing LLM node (single-turn)"
            );

            // 单轮语义：工具全禁（对齐 Dify LlmNode 无工具执行）。
            let decls = config.output_schema.clone().unwrap_or_default();
            let req = NodeLlmRequest {
                agent_id: None,
                model_id,
                prompt: final_prompt,
                system_prompt: config.system_prompt.clone(),
                temperature,
                max_tokens,
                tools: Some(vec![]),
                // Start 图像变量系统级收集（sys.files 语义，LLM 节点 vision）。
                images: collect_pool_images(&pool),
                // 结构化输出契约（声明非空时注入系统提示词）。
                output_contract: (!decls.is_empty())
                    .then(|| output_check::output_contract_instruction(&decls)),
                ..base_request(&ctx).await?
            };
            if decls.is_empty() {
                let (text, usage, _) = run_llm_turn(ctx.executor, ctx.node_id, req)
                    .await
                    .map_err(|e| format!("LLM execution failed: {e}"))?;
                Ok(llm_output(text, usage))
            } else {
                run_structured_turn(
                    ctx.executor,
                    ctx.node_id,
                    req,
                    &decls,
                    StructuredSource::Text,
                )
                .await
                .map_err(|e| format!("LLM execution failed: {e}"))
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Agent 节点（Agent Loop：工具循环，对齐 Dify AgentNode）
// ---------------------------------------------------------------------------

/// Agent 节点：输入策略链处理 prompt 模板 → 经 OrchestrationService 复用
/// SessionService 会话装配执行引擎回合（工具循环直至回合结束）→ 返回
/// `{text, usage, __matched_port}`。
///
/// 参数合并（连线值 > config > 引擎内置默认）：`agent_id`/`model_id`/`tools`/
/// `mcp_servers`/`skills` 由同名端口连线覆盖，`temperature`/`max_tokens` 经
/// `params` 端口（llm_params 节点输出）批量覆盖，覆盖端口不进入提示词策略链。
/// ava 特有面收敛：`mcp_servers` 经注册表过滤仅保留列出 server 的 MCP 工具；
/// `skills` 以系统提示词注记声明可用技能面（经 `Skill` 工具调用）。配置透传：
/// model/温度/max_tokens/工具白名单经 `NodeLlmRequest` 生效；工具面
/// 默认为全量减编排域高危工具（`ORCHESTRATION_BLOCKED_TOOLS`），`tools` 配置
/// 存在时收缩为白名单。节点会话按 run 隔离（`run_id`），上下文不跨运行累积。
///
/// 声明式结构化输出（对齐 Dify agent_v2）：`declared_outputs` 非空时走工具化
/// 路径——注册表追加合成输出工具 `SubmitOutput`（参数 schema 由声明生成），
/// 模型经工具调用提交结构化结果，终态经 type_check + 失败编排决策器
/// （RETRY = 整节点重跑）。
pub(crate) struct AgentHandler;

impl NodeHandler for AgentHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input_data: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?.ok_or("Agent config missing")?;
            let config: AgentNodeConfig = serde_json::from_value(config_val)
                .map_err(|e| format!("Invalid agent config: {e}"))?;
            // 声明式结构化输出（工具化路径，对齐 Dify agent_v2 declared_outputs）。
            let decls = config.declared_outputs.clone().unwrap_or_default();

            let pool = ctx.pool().await;

            // 输入组装：显式引用优先（Dify 语义），否则走旧策略链。
            let prompt_template = config.prompt.clone().unwrap_or_default();
            let mut final_prompt = compose_agent_prompt(
                &prompt_template,
                config.variables.as_deref(),
                &pool,
                &input_data,
            );
            if final_prompt.trim().is_empty() {
                final_prompt = "请处理输入内容".to_string();
            }

            // 连线覆盖合并：连线值 > config（None 时由引擎兜底内置默认）。
            let agent_id = connected_value(&input_data, "agent_id")
                .and_then(string_or_none)
                .or_else(|| config.agent_id.clone());
            let model_id = connected_value(&input_data, "model_id")
                .and_then(string_or_none)
                .or_else(|| config.model_id.clone());
            let tools = connected_value(&input_data, "tools")
                .and_then(as_string_list)
                .or_else(|| config.tools.clone());
            let mcp_servers = connected_value(&input_data, "mcp_servers")
                .and_then(as_string_list)
                .or_else(|| config.mcp_servers.clone());
            let skills = connected_value(&input_data, "skills")
                .and_then(as_string_list)
                .or_else(|| config.skills.clone());
            let params = connected_value(&input_data, "params");
            let temperature = params
                .as_ref()
                .and_then(|p| p.get("temperature"))
                .and_then(Value::as_f64)
                .map(|t| t as f32)
                .or(config.temperature);
            let max_tokens = params
                .as_ref()
                .and_then(|p| p.get("max_tokens"))
                .and_then(Value::as_i64)
                .map(|t| t as i32)
                .or(config.max_tokens);

            info!(
                node_id = %ctx.node_id,
                agent_id = ?agent_id,
                model = ?model_id,
                tools = ?tools,
                mcp_servers = ?mcp_servers,
                skills = ?skills,
                temperature = ?temperature,
                max_tokens = ?max_tokens,
                "Executing Agent node (agent loop)"
            );

            let req = NodeLlmRequest {
                agent_id,
                model_id,
                prompt: final_prompt,
                system_prompt: config.system_prompt.clone(),
                temperature,
                max_tokens,
                tools,
                // MCP/技能面收敛（ava 特有参数通道）：注册表收敛 MCP server 面，
                // 技能经提示词注记声明（Phase C 已落地）。
                mcp_servers,
                skills,
                // Start 图像变量系统级收集（sys.files 语义，多模态输入）。
                images: collect_pool_images(&pool),
                // 声明式结构化输出（工具化路径）：声明非空时注册表追加合成
                // 输出工具（参数 schema 由声明生成），模型经工具调用提交结果。
                output_tool: (!decls.is_empty())
                    .then(|| output_check::declared_outputs_json_schema(&decls)),
                ..base_request(&ctx).await?
            };
            if decls.is_empty() {
                let (text, usage, _) = run_llm_turn(ctx.executor, ctx.node_id, req)
                    .await
                    .map_err(|e| format!("Agent execution failed: {e}"))?;
                Ok(llm_output(text, usage))
            } else {
                run_structured_turn(
                    ctx.executor,
                    ctx.node_id,
                    req,
                    &decls,
                    StructuredSource::Tool,
                )
                .await
                .map_err(|e| format!("Agent execution failed: {e}"))
            }
        })
    }
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
