//! 通用工具模块。

pub mod http;
pub mod ids;
pub mod net;
pub mod paths;
pub mod time;
pub mod transcript;
pub mod workspace;

// 纯函数辅助的扁平 re-export：调用方 `use crate::utils::{...}` 一处导入即可复用。
pub(crate) use ids::{bare_model, parse_plugin_token};
pub use time::{file_mtime_str, now_str};
pub(crate) use transcript::{
    extract_tool_fields, find_session_path, find_tool_args, is_subagent_tool,
    parse_subagent_result, timestamp_from_uuid,
};
