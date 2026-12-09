//! 控制流家族处理器（对齐 Dify 分支节点）：Router / SemanticRouter / Loop / Join。
//!
//! 分支路由统一以输出携带 `__matched_port` 决定激活的出边端口；LLM 判定类
//! 节点（SemanticRouter/Loop）不走 Agent Loop，工具全禁的单轮调用即可。

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use tracing::warn;

use super::cond_eval;
use super::{NodeContext, NodeHandler};
use crate::orchestration::model::{
    LoopNodeConfig, NodeLlmRequest, RouterNodeConfig, SemanticRouterConfig,
};

// ---------------------------------------------------------------------------
// Router 节点：结构化条件组（对齐 Dify IF_ELSE）
// ---------------------------------------------------------------------------

/// Router 节点：按 branches 顺序求值（if/elif 链），首个命中分支端口为
/// `__matched_port`；全部未命中走 ELSE。条件求值零 LLM（见 [`cond_eval`]）。
pub(crate) struct RouterHandler;

impl NodeHandler for RouterHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?.ok_or("Router config missing")?;
            let config: RouterNodeConfig = serde_json::from_value(config_val)
                .map_err(|e| format!("Invalid router config: {e}"))?;
            let pool = ctx.pool().await;
            let matched_port = config
                .branches
                .iter()
                .find(|b| cond_eval::eval_group(&b.group, &pool))
                .map(|b| b.id.clone())
                .unwrap_or_else(|| "ELSE".to_string());
            Ok(serde_json::json!({ "__matched_port": matched_port, "output": input }))
        })
    }
}

// ---------------------------------------------------------------------------
// SemanticRouter 节点：LLM 意图识别
// ---------------------------------------------------------------------------

/// SemanticRouter 节点：LLM 意图识别，返回匹配分支 ID 作为 `__matched_port`。
pub(crate) struct SemanticRouterHandler;

impl NodeHandler for SemanticRouterHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let (config_val, label) = (
                ctx.config()
                    .await?
                    .ok_or("Semantic Router config missing")?,
                ctx.label().await?,
            );
            let config: SemanticRouterConfig = serde_json::from_value(config_val)
                .map_err(|e| format!("Invalid semantic router config: {e}"))?;

            let workspace = {
                let session = ctx.executor.session.lock().await;
                session.workspace_path.clone()
            };

            let branch_descriptions: Vec<String> = config
                .branches
                .iter()
                .map(|b| format!("- ID: {}, 意图: {}", b.id, b.intent))
                .collect();
            let system_prompt = format!(
                "你是一个语义路由分发器。你的任务是根据输入内容，将其分发到最匹配的分支 ID。\n\
                 节点名称: {label}\n\
                 路由逻辑描述: {}\n\
                 可选分支:\n{}\n\
                 请只返回匹配的分支 ID，不要有任何其他解释。",
                config.prompt.clone().unwrap_or_default(),
                branch_descriptions.join("\n")
            );
            let input_str = if input.is_string() {
                input.as_str().unwrap_or_default().to_string()
            } else {
                serde_json::to_string_pretty(&input).unwrap_or_default()
            };

            // 语义路由不需要工具：空白名单全禁（NodeLlmRequest.tools = Some(vec![])）。
            let req = NodeLlmRequest {
                node_id: ctx.node_id.to_string(),
                workspace: std::path::PathBuf::from(workspace),
                run_id: ctx.executor.run_id().to_string(),
                system_prompt: Some(system_prompt),
                model_id: config.model_id.clone(),
                prompt: input_str,
                tools: Some(vec![]),
                ..Default::default()
            };
            let (matched_id, _usage, _) = ctx
                .executor
                .env
                .run_node_llm(req, ctx.executor.cancellation())
                .await
                .map_err(|e| format!("Semantic routing LLM call failed: {e}"))?;

            // 分支存在性校验：LLM 幻觉返回无效 ID 时回退首个分支，避免流程静默中断。
            let final_id = if config.branches.iter().any(|b| b.id == matched_id.trim()) {
                matched_id.trim().to_string()
            } else {
                let fallback = config
                    .branches
                    .first()
                    .map(|b| b.id.clone())
                    .unwrap_or_else(|| matched_id.trim().to_string());
                warn!(invalid_branch_id = %matched_id, fallback = %fallback, "SemanticRouter: invalid branch_id, falling back");
                fallback
            };

            Ok(serde_json::json!({ "__matched_port": final_id, "output": input }))
        })
    }
}

// ---------------------------------------------------------------------------
// Loop 节点：max_retries 兜底 + feedback 存在时 LLM 判定 next/back
// ---------------------------------------------------------------------------

/// Loop 节点：max_retries 兜底 + feedback 存在时 LLM 判定 next/back。
pub(crate) struct LoopHandler;

impl NodeHandler for LoopHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?;
            // 迭代计数存运行态（RunState.iterations）：back 递增 / next 重置。
            let current_iteration = ctx.executor.node_iteration(ctx.node_id).await;
            let Some(config_val) = config_val else {
                return Ok(serde_json::json!({ "__matched_port": "next", "output": input }));
            };
            let config: LoopNodeConfig = serde_json::from_value(config_val)
                .map_err(|e| format!("Invalid loop config: {e}"))?;

            // 达到 max_retries 强制退出循环（防 LLM 持续判定 back 死循环）。
            if current_iteration >= config.max_retries {
                warn!(
                    iteration = current_iteration,
                    max_retries = config.max_retries,
                    "LoopNode reached max_retries, forcing 'next'"
                );
                return Ok(serde_json::json!({ "__matched_port": "next", "output": input }));
            }

            // 无 feedback 输入时直接通过。
            let feedback = input
                .as_object()
                .and_then(|obj| obj.get("inputs"))
                .and_then(|i| i.get("feedback"))
                .cloned()
                .unwrap_or(Value::Null);
            if feedback.is_null() {
                return Ok(serde_json::json!({ "__matched_port": "next", "output": input }));
            }

            let workspace = {
                let session = ctx.executor.session.lock().await;
                session.workspace_path.clone()
            };
            let feedback_str = if feedback.is_string() {
                feedback.as_str().unwrap_or_default().to_string()
            } else {
                serde_json::to_string_pretty(&feedback).unwrap_or_default()
            };
            let system_prompt = format!(
                "你是一个循环/审核节点控制器。你的任务是根据反馈内容，判断是'通过（next）'还是'打回重做（back）'。\n\
                 通过条件: {}\n\
                 请只返回 'next' 或 'back'，不要有任何其他解释。",
                config.condition
            );

            // Loop 判定不需要工具：空白名单全禁（NodeLlmRequest.tools = Some(vec![])）。
            let req = NodeLlmRequest {
                node_id: ctx.node_id.to_string(),
                workspace: std::path::PathBuf::from(workspace),
                run_id: ctx.executor.run_id().to_string(),
                system_prompt: Some(system_prompt),
                prompt: feedback_str,
                tools: Some(vec![]),
                ..Default::default()
            };
            let (decision, _usage, _) = ctx
                .executor
                .env
                .run_node_llm(req, ctx.executor.cancellation())
                .await
                .map_err(|e| format!("Loop decision LLM call failed: {e}"))?;

            let matched_port = if decision.trim().to_lowercase().contains("next") {
                "next"
            } else {
                "back"
            };
            Ok(serde_json::json!({ "__matched_port": matched_port, "output": input }))
        })
    }
}

// ---------------------------------------------------------------------------
// Join 节点：wait_all 语义合并
// ---------------------------------------------------------------------------

/// Join 节点：合并所有上游输出（`inputs` 对象整体作为输出）。
pub(crate) struct JoinHandler;

impl NodeHandler for JoinHandler {
    fn run<'a>(
        &'a self,
        _ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move { Ok(join_output(input)) })
    }
}

/// Join 输出构造（纯函数便于单测）：`inputs` 对象整体作为输出。
fn join_output(input: Value) -> Value {
    if let Some(obj) = input.as_object() {
        if let Some(inputs) = obj.get("inputs").and_then(|i| i.as_object()) {
            return Value::Object(inputs.clone());
        }
    }
    Value::Null
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
