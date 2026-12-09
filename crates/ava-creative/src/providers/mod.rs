//! 创作 Provider 实现。

pub mod aliyun;
pub mod minimax;
pub mod openai;
pub mod registry;
pub mod volcengine;

pub use registry::build_provider;
