//! HTTP/WS 中间件层。

pub mod auth;
pub mod identity;
pub mod login_guard;
pub mod seat_guard;

pub use auth::{a2a_auth, origin_guard};
pub use identity::Identity;
pub use login_guard::{login_guard, GuardState};
pub use seat_guard::seat_guard;
