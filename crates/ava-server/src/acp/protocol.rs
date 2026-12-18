//! ACP 协议方法分发 —— 复用官方 SDK 的 schema 类型与 handler 链。
//!
//! 已实现的方法：
//! - `initialize`：协商协议版本与能力，返回 `InitializeResponse`
//! - `session/new`：按 cwd 新建会话，返回 `NewSessionResponse`
//! - `session/load`：按 id 加载既有会话，返回 `LoadSessionResponse`
//! - `session/resume`：恢复既有会话，返回 `ResumeSessionResponse`
//! - `session/close`：关闭会话，返回 `CloseSessionResponse`
//! - `session/prompt`：经 run_host 启动一轮 run，流式回传
//!   `agent_message_chunk` / `agent_thought_chunk` / `tool_call` 等，最后返回
//!   `PromptResponse`
//! - `session/cancel`（通知）：取消当前 prompt 回合
//! - `session/set_config_option`：模型切换（运行时覆盖）

use std::sync::Arc;

use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, CloseSessionRequest, CloseSessionResponse,
    CurrentModeUpdate, InitializeRequest, InitializeResponse, LoadSessionRequest,
    LoadSessionResponse, NewSessionRequest, NewSessionResponse, PromptCapabilities, PromptRequest,
    PromptResponse, ResumeSessionRequest, ResumeSessionResponse, SessionCapabilities,
    SessionCloseCapabilities, SessionNotification, SessionResumeCapabilities, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, SetSessionModeRequest,
    SetSessionModeResponse, StopReason,
};
use agent_client_protocol::{ConnectionTo, Responder};

use ava_providers::InputContentBlock;

use crate::acp::bridge::EventBridge;
use crate::acp::session::AcpSession;
use crate::acp::transport::AcpContext;
use crate::session_run::{RunInput, RunSource, SessionEvent};

/// Agent 实现信息（initialize 握手时上报）。
const AGENT_NAME: &str = "ava";
const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 处理 `initialize` 请求。
pub async fn on_initialize(
    ctx: &AcpContext,
    req: InitializeRequest,
    responder: Responder<InitializeResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let _ = ctx;
    let caps = AgentCapabilities::new()
        .prompt_capabilities(PromptCapabilities::new())
        .session_capabilities(
            SessionCapabilities::new()
                .resume(SessionResumeCapabilities::new())
                .close(SessionCloseCapabilities::new()),
        );

    responder.respond(
        InitializeResponse::new(req.protocol_version)
            .agent_capabilities(caps)
            .agent_info(agent_client_protocol::schema::v1::Implementation::new(
                AGENT_NAME,
                AGENT_VERSION,
            )),
    )
}

/// 处理 `session/new` 请求。
pub async fn on_new_session(
    ctx: &AcpContext,
    req: NewSessionRequest,
    responder: Responder<NewSessionResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let cwd = resolve_cwd(ctx, &req.cwd);
    let session = match AcpSession::create(ctx, cwd).await {
        Ok(s) => s,
        Err(e) => {
            return responder
                .respond_with_error(agent_client_protocol::Error::internal_error().data(e))
        }
    };

    let session_id = session.session_id.clone();
    ctx.sessions
        .write()
        .await
        .insert(session_id.clone(), Arc::new(session));

    responder.respond(NewSessionResponse::new(session_id))
}

/// 处理 `session/load` 请求。
pub async fn on_load_session(
    ctx: &AcpContext,
    req: LoadSessionRequest,
    responder: Responder<LoadSessionResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let cwd = resolve_cwd(ctx, &req.cwd);
    let session = match AcpSession::load(ctx, cwd, &req.session_id.0).await {
        Ok(s) => s,
        Err(e) => {
            return responder
                .respond_with_error(agent_client_protocol::Error::invalid_request().data(e))
        }
    };

    let session_id = session.session_id.clone();
    ctx.sessions
        .write()
        .await
        .insert(session_id, Arc::new(session));

    responder.respond(LoadSessionResponse::new())
}

/// 处理 `session/resume` 请求。
pub async fn on_resume_session(
    ctx: &AcpContext,
    req: ResumeSessionRequest,
    responder: Responder<ResumeSessionResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let cwd = resolve_cwd(ctx, &req.cwd);
    let session = match AcpSession::resume(ctx, cwd, &req.session_id.0).await {
        Ok(s) => s,
        Err(e) => {
            return responder
                .respond_with_error(agent_client_protocol::Error::invalid_request().data(e))
        }
    };

    let session_id = session.session_id.clone();
    ctx.sessions
        .write()
        .await
        .insert(session_id, Arc::new(session));

    responder.respond(ResumeSessionResponse::new())
}

/// 处理 `session/close` 请求。
pub async fn on_close_session(
    ctx: &AcpContext,
    req: CloseSessionRequest,
    responder: Responder<CloseSessionResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let session_id = req.session_id.to_string();

    // 取消进行中的工作并移除会话。
    if let Some(session) = ctx.sessions.read().await.get(&session_id) {
        session.cancel();
    }
    ctx.sessions.write().await.remove(&session_id);

    responder.respond(CloseSessionResponse::new())
}

/// 处理 `session/cancel` 通知。
pub async fn on_cancel(
    ctx: &AcpContext,
    req: CancelNotification,
    cx: ConnectionTo<agent_client_protocol::role::acp::Client>,
) -> Result<(), agent_client_protocol::Error> {
    let _ = cx;
    let session_id = req.session_id.to_string();
    if let Some(session) = ctx.sessions.read().await.get(&session_id) {
        session.cancel();
    }
    Ok(())
}

/// 处理 `session/set_mode` 请求。
///
/// 仅接受默认模式 `default`，并回发 `CurrentModeUpdate` 通知确认。
pub async fn on_set_mode(
    ctx: &AcpContext,
    req: SetSessionModeRequest,
    responder: Responder<SetSessionModeResponse>,
    cx: ConnectionTo<agent_client_protocol::role::acp::Client>,
) -> Result<(), agent_client_protocol::Error> {
    let session_id = req.session_id.to_string();
    let mode_id = req.mode_id.0.to_string();

    // 仅支持默认模式；其余模式返回不支持。
    if mode_id != "default" {
        return responder.respond_with_error(
            agent_client_protocol::Error::invalid_request()
                .data(format!("unsupported mode: {mode_id}")),
        );
    }

    // 回发模式变更通知。
    let _ = cx.send_notification(SessionNotification::new(
        session_id,
        SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new("default")),
    ));

    let _ = ctx;
    responder.respond(SetSessionModeResponse::new())
}

/// 处理 `session/set_config_option` 请求（模型切换）。
///
/// 支持 `model` 配置项：把新模型写入会话运行时覆盖（prompt 时并入
/// `RunInput.model`，装配期按其解析 provider）。
pub async fn on_set_config_option(
    ctx: &AcpContext,
    req: SetSessionConfigOptionRequest,
    responder: Responder<SetSessionConfigOptionResponse>,
) -> Result<(), agent_client_protocol::Error> {
    let session_id = req.session_id.to_string();
    let config_id = req.config_id.0.to_string();

    let session: Arc<AcpSession> = {
        let guard = ctx.sessions.read().await;
        match guard.get(&session_id) {
            Some(s) => Arc::clone(s),
            None => {
                return responder.respond_with_error(
                    agent_client_protocol::Error::invalid_request()
                        .data(format!("unknown session: {session_id}")),
                )
            }
        }
    };

    // 处理 model 配置项：从值中提取模型名，写入运行时覆盖。
    let mut current_model = ctx.default_model.clone();
    if config_id == "model" {
        let model_name = match &req.value {
            agent_client_protocol::schema::v1::SessionConfigOptionValue::ValueId { value } => {
                value.0.to_string()
            }
            _ => {
                return responder.respond_with_error(
                    agent_client_protocol::Error::invalid_request()
                        .data("model option requires a value id"),
                )
            }
        };
        *session
            .model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(model_name.clone());
        current_model = model_name;
    }

    // 构造当前配置选项回执。
    let option = agent_client_protocol::schema::v1::SessionConfigOption::select(
        "model",
        "模型",
        current_model.clone(),
        vec![
            agent_client_protocol::schema::v1::SessionConfigSelectOption::new(
                current_model.clone(),
                current_model,
            ),
        ],
    );

    responder.respond(SetSessionConfigOptionResponse::new(vec![option]))
}

/// 处理 `session/prompt` 请求。
///
/// 从注册表取出会话，经 run_host 启动一轮 run（先订阅广播通道再 `start_run`，
/// 避免丢事件），把 `SessionEvent` 桥接为 `SessionUpdate` 通知流式回传；终态
/// （`TurnEnd` / `Interrupted`）后返回 `PromptResponse`。
pub async fn on_prompt(
    ctx: &AcpContext,
    req: PromptRequest,
    responder: Responder<PromptResponse>,
    cx: ConnectionTo<agent_client_protocol::role::acp::Client>,
) -> Result<(), agent_client_protocol::Error> {
    let session_id = req.session_id.to_string();

    // 取出会话（Arc 克隆，避免持锁跨 await）。
    let session: Arc<AcpSession> = {
        let guard = ctx.sessions.read().await;
        match guard.get(&session_id) {
            Some(s) => Arc::clone(s),
            None => {
                return responder.respond_with_error(
                    agent_client_protocol::Error::invalid_request()
                        .data(format!("unknown session: {session_id}")),
                )
            }
        }
    };

    // 把连接注入审批器，使其能把 `requestPermission` 转发给客户端。
    session.approver.set_connection(cx.clone()).await;

    // 提取用户文本（拼接所有 Text 块；其余块类型暂不映射）。
    let text = req
        .prompt
        .iter()
        .filter_map(|b| match b {
            agent_client_protocol::schema::v1::ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    // 运行时模型覆盖（set_config_option 写入；None 用会话默认模型）。
    let model = session
        .model
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    // 把 responder 移入后台任务，流式消费事件并回传通知。
    // 事件循环要求 handler 不阻塞，因此推理在 spawn 的任务中执行。
    let sessions = Arc::clone(&ctx.session_service);
    let sid = session_id.clone();
    let task_cx = cx.clone();
    let task_approver = Arc::clone(&session.approver);
    let mut cancel_rx = session.cancel_rx();
    // 程序化路径（ACP 无请求身份上下文）：spawn 期捕获座位分区（显式化）。
    let partition = sessions.partition_for_current();
    cx.spawn(async move {
        // 先订阅后启动（避免丢事件）。
        let mut rx = match sessions.subscribe(&partition, &sid).await {
            Ok(rx) => rx,
            Err(e) => {
                task_approver.clear_connection().await;
                let _ = responder.respond_with_error(
                    agent_client_protocol::Error::internal_error().data(e),
                );
                return Ok(());
            }
        };
        let input = RunInput {
            content: vec![InputContentBlock::Text { text }],
            model,
            source: RunSource::User,
            ..RunInput::default()
        };
        let host = match sessions.run_host() {
            Ok(host) => host,
            Err(e) => {
                task_approver.clear_connection().await;
                let _ = responder.respond_with_error(
                    agent_client_protocol::Error::internal_error().data(e),
                );
                return Ok(());
            }
        };
        // 启动 run：ACP 客户端串行 prompt，忙碌理论不触发；防御性返回错误。
        if let Err(e) = host.start_run(&sid, input).await {
            task_approver.clear_connection().await;
            let _ = responder.respond_with_error(
                agent_client_protocol::Error::internal_error().data(e),
            );
            return Ok(());
        }

        let mut bridge = EventBridge::new();
        let mut stop = StopReason::EndTurn;
        loop {
            tokio::select! {
                // 客户端请求取消：真中断（cancel token + 清未决审批），继续
                // 消费至终态事件（run_end{outcome:"interrupted"}）。
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        let _ = sessions.interrupt(&partition, &sid).await;
                    }
                }
                event = rx.recv() => {
                    match event {
                        Ok(event) => {
                            // 终态判定：run_end 单帧（每 turn 的 turn_end 轻事件
                            // 不作终态）；模型错误进 outcome=model_error。
                            let terminal = matches!(&event, SessionEvent::RunEnd { .. });
                            for update in bridge.bridge(&event) {
                                let _ = task_cx.send_notification(SessionNotification::new(sid.clone(), update));
                            }
                            if terminal {
                                if matches!(
                                    &event,
                                    SessionEvent::RunEnd { outcome, .. }
                                        if outcome == "interrupted"
                                ) {
                                    stop = StopReason::Cancelled;
                                }
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(session = %sid, dropped = n, "acp 事件订阅滞后");
                            // 终态事件可能落在被丢弃区间：run 已收尾则直接结束。
                            if host.is_busy(&sid).is_none() {
                                break;
                            }
                            continue;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }

        // prompt 结束，清除连接句柄，避免跨回合复用失效连接。
        task_approver.clear_connection().await;

        responder.respond(PromptResponse::new(stop))
    })?;

    Ok(())
}

/// 解析工作目录：请求中的绝对路径优先，否则回退工作区根。
fn resolve_cwd(ctx: &AcpContext, cwd: &std::path::Path) -> std::path::PathBuf {
    if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        ctx.workspace_root.join(cwd)
    }
}
