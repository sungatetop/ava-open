//! ava-creative：创作（Creative）模块。
//!
//! 管理创作模型（图片/视频/音频生成）与创作类任务，对接阿里云 DashScope、
//! OpenAI、MiniMax 等供应商，并提供任务提交/轮询/下载能力。

pub mod file;
pub mod manager;
pub mod provider;
pub mod providers;
pub mod types;

pub use manager::CreativeManager;
pub use provider::CreativeProvider;
pub use types::{
    CreativeDefaultEntry, CreativeDefaults, CreativeModelView, CreativeParams,
    CreativeProviderConfig, CreativeStatus, CreativeTask, CreativeTaskType,
};
// 统一模型信息（来自 ava-providers），全链路共享。
pub use ava_providers::{ModelEntry, ModelPrice};
