//! 会话驱动（S3/S4/S7）：按 `ava-harness` 门面 [`AgentRuntime`] 装配执行主循环。
//!
//! 三类执行入口统一走门面装配（宿主只注入端口与已解析产物）：
//!
//! - 一次性 run：`ava-harness` 门面 [`AgentRuntime::run`]；
//! - 常驻 run：门面 [`AgentRuntime::drive`]（`resident=true` 内核循环，`inbox`
//!   空时不散场）；
//! - 续跑（reactive 自愈）：`resume: true` 的 [`AgentRuntime::run`]（不注入新
//!   输入，末条非 assistant / 历史非空校验由内核承担）。
//!
//! 装配在门面内完成，宿主只注入端口（provider 解析器、工具面直传、钩子、配置
//! 覆盖）与已解析产物；三类入口共用同一 `RunSink`、取消令牌与 `LoopHooks`，
//! 返回同构 [`RunOutput`]。
//!
//! **压缩由门面挂载**（S6 起，[ADR-003]）：宿主 `transform_context` 只余 hook
//! 上下文注入组合，压缩工厂经 [`static_compaction_factory`] 交给
//! [`AgentRuntime::with_compaction`]，与宿主的 `context_usage` / 手工压缩共享同一
//! 份策略实例，保证同一条路径上压缩只跑一次。
//!
//! [ADR-003]: file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-003-compaction-ownership-moves-under-driver.md

use std::sync::Arc;

use ava_harness::agent_runtime::{AgentDeps, AgentInput, AgentRuntime};
use ava_harness::{AgentContext, AgentMessage, LoopConfig, ResolvedModel, RunOutput};
use tokio_util::sync::CancellationToken;

use super::sink::RunSink;
use super::SessionRunHandle;
use crate::assembly::runtime_ports::{facade_parts, static_compaction_factory, RouterProviderResolver};

/// 一次主循环调用的入参（装配产物中与循环相关的部分）。
pub(crate) struct LoopRun<'a> {
    /// 会话运行句柄（门面路径取 provider 解析器与默认模型）。
    pub handle: &'a Arc<SessionRunHandle>,
    pub prompts: Vec<AgentMessage>,
    pub context: &'a mut AgentContext,
    pub config: &'a LoopConfig,
    pub cancel: &'a CancellationToken,
    pub resolved: &'a ResolvedModel,
    pub sink: Arc<RunSink>,
}

/// 一次常驻 run 的入参（字段同 [`LoopRun`]，语义为「inbox 空不散场」）。
pub(crate) struct ResidentRun<'a> {
    pub handle: &'a Arc<SessionRunHandle>,
    pub prompts: Vec<AgentMessage>,
    pub context: &'a mut AgentContext,
    pub config: &'a LoopConfig,
    pub cancel: &'a CancellationToken,
    pub resolved: &'a ResolvedModel,
    pub sink: Arc<RunSink>,
}

/// 一次续跑（reactive 自愈）的入参：不注入新输入，以 `context` 末条非 assistant
/// 消息续跑一轮。
pub(crate) struct ContinueRun<'a> {
    pub handle: &'a Arc<SessionRunHandle>,
    pub context: &'a mut AgentContext,
    pub config: &'a LoopConfig,
    pub cancel: &'a CancellationToken,
    pub resolved: &'a ResolvedModel,
    pub sink: Arc<RunSink>,
}

/// 经门面执行一次主循环。
///
/// 成功后 `run.context.messages` 包含本轮新增消息（宿主随后基于该 `messages` 做
/// `prompt_too_long` 自愈）；失败时 `run.context.messages` 不变。
pub(crate) async fn run_session_loop(run: LoopRun<'_>) -> Result<RunOutput, String> {
    let LoopRun {
        handle,
        prompts,
        context,
        config,
        cancel,
        resolved,
        sink,
    } = run;
    let input = if prompts.is_empty() {
        // 无新输入（`RunSource::Retry` 等空输入续跑）：门面以 `resume`
        // 表达「不注入输入、从末条用户锚点继续推理」（内核额外校验末条非
        // assistant / 历史非空）。
        AgentInput {
            resume: true,
            ..facade_input(context, config, cancel, resolved, &sink)
        }
    } else {
        AgentInput {
            opening: prompts,
            ..facade_input(context, config, cancel, resolved, &sink)
        }
    };
    let runtime = facade_runtime(handle);
    run_facade(runtime, input, context).await
}

/// 经门面执行一次常驻 run（S4）：[`AgentRuntime::drive`]（同一常驻内核，
/// `inbox` 空时不散场，返回本段新增消息与收口原因）。
pub(crate) async fn run_resident_loop(run: ResidentRun<'_>) -> Result<RunOutput, String> {
    let ResidentRun {
        handle,
        prompts,
        context,
        config,
        cancel,
        resolved,
        sink,
    } = run;
    let input = AgentInput {
        opening: prompts,
        ..facade_input(context, config, cancel, resolved, &sink)
    };
    let runtime = facade_runtime(handle);
    let output = runtime
        .drive(input)
        .await
        .map_err(|err| err.to_string())?;
    let messages = output.messages;
    context.messages.extend(messages.iter().cloned());
    Ok(RunOutput {
        messages,
        reason: output.reason,
    })
}

/// 经门面执行一次续跑（S4）：`resume` 入口（内核做末条非 assistant / 历史非空
/// 校验）。
pub(crate) async fn run_continue_loop(run: ContinueRun<'_>) -> Result<RunOutput, String> {
    let ContinueRun {
        handle,
        context,
        config,
        cancel,
        resolved,
        sink,
    } = run;
    let input = AgentInput {
        resume: true,
        ..facade_input(context, config, cancel, resolved, &sink)
    };
    let runtime = facade_runtime(handle);
    run_facade(runtime, input, context).await
}

/// 门面调用收口：把本段新增消息回写宿主上下文（门面持有的是 `history` 副本），
/// 返回同构 [`RunOutput`]。
async fn run_facade(
    runtime: AgentRuntime,
    input: AgentInput,
    context: &mut AgentContext,
) -> Result<RunOutput, String> {
    let output = runtime.run(input).await.map_err(|err| err.to_string())?;
    let messages = output.messages;
    context.messages.extend(messages.iter().cloned());
    Ok(RunOutput {
        messages,
        reason: output.reason,
    })
}

/// 门面依赖：历史与工具面直传，钩子/配置覆盖沿用宿主既有装配。
fn facade_deps(handle: &Arc<SessionRunHandle>) -> AgentDeps {
    AgentDeps {
        // 已解析产物直传，解析器实际不参与；保留真实实现避免门面路径在
        // `resolved` 缺省时静默退化成不可解析。
        provider: Arc::new(RouterProviderResolver::new(
            Arc::clone(&handle.deps.router),
            None,
            handle.deps.default_model.clone(),
        )),
        tools: None,
    }
}

/// 门面实例：依赖 + （可选）压缩工厂。
///
/// 宿主 `transform_context` 只余注入组合（压缩不再手挂，见
/// `session_run::hooks::compose_transform`），压缩由门面在此挂载——工厂返回宿主
/// 已装配的策略实例，门面与宿主的 `context_usage` / 手工压缩共享同一份状态。
fn facade_runtime(handle: &Arc<SessionRunHandle>) -> AgentRuntime {
    let runtime = AgentRuntime::new(facade_deps(handle)).without_inbox();
    match &handle.compaction {
        Some(strategy) => runtime.with_compaction(static_compaction_factory(Arc::clone(strategy))),
        None => runtime,
    }
}

/// 门面入参公共部分（三类入口共用；调用方按需 `.opening` / `.resume` 覆盖）。
fn facade_input(
    context: &AgentContext,
    config: &LoopConfig,
    cancel: &CancellationToken,
    resolved: &ResolvedModel,
    sink: &Arc<RunSink>,
) -> AgentInput {
    let parts = facade_parts(config.clone());
    AgentInput {
        tools: Some(context.tools.clone()),
        history: context.messages.clone(),
        system_prompt: context.system_prompt.clone(),
        hooks: parts.hooks,
        config_overrides: Some(parts.overrides),
        cancel: cancel.clone(),
        sinks: vec![sink.sink()],
        resolved: Some(resolved.clone()),
        ..Default::default()
    }
}
