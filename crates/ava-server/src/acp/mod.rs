//! ACP（Agent Client Protocol）接入面 —— 复用官方 Rust SDK。
//!
//! 架构（遵循官方 `agent-client-protocol` 协议）：
//! - `transport`：stdio / WS / SSE 传输（官方 SDK `connect_to`）
//! - `protocol`：ACP 协议方法分发（initialize / session/* / prompt / cancel …）
//! - `session`：ACP 会话（复用 server 会话 run 宿主 `SessionRunHandle` +
//!   `ava-transcript` 持久化）
//! - `bridge`：会话事件（`SessionEvent`）→ ACP `SessionUpdate` 转换
//! - `permissions`：`Approver` → ACP `requestPermission` 委托
//!
//! 本模块仅承载 ava 差异化部分（事件桥接 + 权限委托），协议与传输层由
//! `agent-client-protocol` / `agent-client-protocol-http` 提供。

pub mod bridge;
pub mod permissions;
pub mod protocol;
pub mod session;
pub mod transport;

pub use session::AcpSession;
pub use transport::{serve_stdio, serve_ws, AcpContext};
