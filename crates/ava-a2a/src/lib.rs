//! ava-a2a：A2A（Agent2Agent）协议 v1.0 适配层，基于社区 SDK [`a2a-rs`](https://crates.io/crates/a2a-rs)。
//!
//! 用于实现 **Ava 主智能体实例之间**的跨实例协作：每个 Ava 实例同时承担
//! A2A Server（对外暴露）与 A2A Client（对外调用）两种角色，通过 A2A v1.0 标准
//! 互相发现（AgentCard）、委派任务（Task）、同步状态（SSE）、交换结果（Artifact）。
//!
//! 本 crate 是对 `a2a-rs` 的薄封装：
//! - 重新导出 v1.0 标准领域类型（proto-json camelCase 序列化）与端口/适配器，
//!   作为 workspace 内的统一导入点；
//! - [`A2aClient`]：按目标端点发起调用的轻量客户端（JSON-RPC 绑定）；
//! - [`result_text`] 等便捷工具。
//!
//! 本 crate 不依赖业务层（ava-server）；Server 侧通过 [`AsyncMessageHandler`]
//! 端口由上层（ava-server）实现业务，经 [`JsonRpcAdapter`] 暴露 JSON-RPC 端点。

// —— v1.0 标准领域类型 ——
pub use a2a_rs::domain::{
    A2AError, AgentCapabilities, AgentCard, AgentCardSignature, AgentExtension, AgentInterface,
    AgentProvider, AgentSkill, Artifact, Message, Part, Role, SendCompletion, Task,
    TaskPushNotificationConfig, TaskState, TaskStatus,
};
pub use a2a_rs::domain::ids::{ContextId, TaskId};

// —— 端口 trait（Server/Client 两侧的扩展点）——
pub use a2a_rs::{
    AsyncMessageHandler, AsyncNotificationManager, AsyncNotificationManagerExt, AsyncPushNotifier,
    AsyncStreamingHandler, AsyncTaskLifecycle, AsyncTaskQuery, Transport,
};

// —— 服务端请求上下文 ——
pub use a2a_rs::RequestContext;

// —— 卡片信息提供端口（extended agent card 扩展点，阶段 6 P2）——
pub use a2a_rs::services::server::AgentInfoProvider;

// —— 认证体系（securitySchemes + Authenticator / principal）——
pub use a2a_rs::domain::SecurityScheme;
pub use a2a_rs::port::{AuthContext, AuthContextExtractor, AuthPrincipal};
pub use a2a_rs::Authenticator;

// —— 流式/实时更新事件（SSE 订阅）——
pub use a2a_rs::{TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
// 订阅流事件项与回调订阅端口（客户端 StreamResponse 消费 / 测试桩）。
pub use a2a_rs::port::{StreamEvent, StreamItem};
pub use a2a_rs::port::streaming_handler::Subscriber;

// —— 客户端/服务端适配器 ——
pub use a2a_rs::adapter::{
    ClientConfig, HttpClient, InMemoryStreamingHandler, InMemoryTaskStorage, JsonRpcAdapter,
    JsonRpcClient, SimpleAgentInfo,
};

// —— Server 侧业务扩展点：Responder（业务决策）+ 生命周期托管 handler ——
pub use a2a_rs::adapter::business::{EchoResponder, Responder, ResponderMessageHandler};

// —— 服务端路由装配 ——
pub use a2a_rs::adapter::jsonrpc_router;
pub use a2a_rs::adapter::rest_router;

// —— AgentCard 发现（well-known 探测）——
pub use a2a_rs::{fetch_agent_card, fetch_agent_card_with};

mod client;
// —— 客户端 ——
pub use client::{
    input_required_prompt, result_text, with_skill_metadata, A2aClient, A2aReply,
    InputRequiredPrompt,
};

// —— AgentCard 卡签名（阶段 6 P1：RFC 8785 JCS + Ed25519 JWS，TOFU）——
pub mod signing;

// —— push webhook JWT 安全层（阶段 6 P2 补充：Ed25519 JWT + JWKS）——
pub mod push;
