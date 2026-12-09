//! ACP 传输层 —— stdio 与 WS/SSE。
//!
//! 复用官方 SDK：`agent-client-protocol`（stdio）与 `agent-client-protocol-http`（WS/SSE）。
//! 本模块仅做装配与桥接，协议编解码由 SDK 承担。
//!
//! `serve_stdio` 用官方 `Agent::builder()` + handler 链装配，把 ACP 协议方法
//! （initialize / session/new / session/prompt）分发到 `protocol` 模块，并复用
//! server 会话 run 宿主（`SessionService::build_acp_handle`）完成真实推理。
//! `serve_ws` 用 `AcpHttpServer` 提供 WS/HTTP 远程接入。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::role::acp::Agent;
use agent_client_protocol::schema::v1::{
    CancelNotification, CloseSessionRequest, InitializeRequest, LoadSessionRequest,
    NewSessionRequest, PromptRequest, ResumeSessionRequest, SetSessionConfigOptionRequest,
    SetSessionModeRequest,
};
use agent_client_protocol::Stdio;

use super::protocol;
use super::session::AcpSession;

/// 承载 ACP Agent 的共享状态（会话服务、会话注册表、工作区）。
///
/// 各 handler 通过 `Clone` 捕获本上下文，从而在 stdio 连接生命周期内共享。
/// 工具面 / 子代理 / 权限由 `SessionService` 装配（`RegistryScope::Session`
/// 内建子代理接线），本上下文不再自建引擎组件。
#[derive(Clone)]
pub struct AcpContext {
    /// 会话注册表（按 session_id 管理 ACP 会话）。
    pub sessions: Arc<tokio::sync::RwLock<HashMap<String, Arc<AcpSession>>>>,
    /// 会话服务（句柄装配 / 事件订阅 / 中断）。
    pub session_service: Arc<crate::sessions::SessionService>,
    /// 工作区根目录（`session/new` 未提供绝对 cwd 时的回退根）。
    pub workspace_root: PathBuf,
    /// 会话持久化数据目录。
    pub data_dir: PathBuf,
    /// 当前座位槽（P5）：ACP 会话句柄按座位分区装配（未登录回退公共根）。
    pub seat: Arc<crate::seat::SeatSlot>,
    /// 默认模型名（`session/set_config_option` 回执显示用；运行时覆盖在
    /// `AcpSession.model`）。
    pub default_model: String,
    /// 跨会话共享的扩展工具（creative/browser/memory/skill/worktree），随
    /// `build_acp_handle` 注入会话工具面（原生 `Arc<dyn AgentTool>` 共享只读列表）。
    pub extra_tools: Arc<Vec<Arc<dyn ava_harness::tool::AgentTool>>>,
}

impl AcpContext {
    /// 构造 ACP 上下文（复用 server 会话服务装配）。
    pub fn new(
        session_service: Arc<crate::sessions::SessionService>,
        workspace_root: PathBuf,
        data_dir: PathBuf,
        seat: Arc<crate::seat::SeatSlot>,
        default_model: String,
        extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    ) -> Self {
        Self {
            sessions: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            session_service,
            workspace_root,
            data_dir,
            seat,
            default_model,
            extra_tools: Arc::new(extra_tools),
        }
    }
}

/// 装配 ACP Agent（handler 链），返回 SDK `Builder`。
///
/// 该 `Builder` 实现 `ConnectTo<Client>`，可连接 stdio、WS/HTTP 等任意传输。
fn build_agent(
    ctx: AcpContext,
) -> impl agent_client_protocol::ConnectTo<agent_client_protocol::role::acp::Client> {
    let ctx_initialize = ctx.clone();
    let ctx_new_session = ctx.clone();
    let ctx_load = ctx.clone();
    let ctx_resume = ctx.clone();
    let ctx_close = ctx.clone();
    let ctx_cancel = ctx.clone();
    let ctx_set_mode = ctx.clone();
    let ctx_set_config = ctx.clone();
    let ctx_prompt = ctx;

    Agent
        .builder()
        .name(format!("ava-acp-{}", std::process::id()))
        .on_receive_request(
            async move |req: InitializeRequest, responder, _cx| {
                protocol::on_initialize(&ctx_initialize, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: NewSessionRequest, responder, _cx| {
                protocol::on_new_session(&ctx_new_session, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: LoadSessionRequest, responder, _cx| {
                protocol::on_load_session(&ctx_load, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ResumeSessionRequest, responder, _cx| {
                protocol::on_resume_session(&ctx_resume, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CloseSessionRequest, responder, _cx| {
                protocol::on_close_session(&ctx_close, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |req: CancelNotification, cx| {
                protocol::on_cancel(&ctx_cancel, req, cx).await
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: SetSessionModeRequest, responder, cx| {
                protocol::on_set_mode(&ctx_set_mode, req, responder, cx).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: SetSessionConfigOptionRequest, responder, _cx| {
                protocol::on_set_config_option(&ctx_set_config, req, responder).await
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: PromptRequest, responder, cx| {
                protocol::on_prompt(&ctx_prompt, req, responder, cx).await
            },
            agent_client_protocol::on_receive_request!(),
        )
}

/// stdio 服务器：从 stdin 读取、stdout 写入 ACP 消息。
///
/// 装配 ACP 协议方法并连接 `Stdio` 传输。
pub async fn serve_stdio(ctx: AcpContext) -> Result<(), String> {
    use agent_client_protocol::ConnectTo;
    let result = ConnectTo::connect_to(build_agent(ctx), Stdio::new()).await;
    result.map_err(|e| e.to_string())
}

/// WS/HTTP 服务器：为远程客户端提供 ACP 接入（P5）。
///
/// 用 `AcpHttpServer` 在默认路由 `/acp` 上提供 WebSocket 与 HTTP 双向通道；
/// 每个连接由 SDK 内部按需创建 agent 实例（复用 `build_agent` 的 handler 链）。
/// 返回生成的 axum `Router`，由调用方 merge 进主服务器。
pub fn serve_ws(ctx: AcpContext) -> axum::Router {
    use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};

    let server = AcpHttpServer::new(move || build_agent(ctx.clone()));
    server
        .with_options(ServerOptions {
            path: "/acp".to_string(),
            cors: CorsOptions::allow_any_origin(),
            health_endpoint: true,
        })
        .into_router()
}
