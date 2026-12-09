//! ava-comfy：ComfyUI 原生 API 集成模块（独立模块，不依赖引擎/传输层）。
//!
//! 职责链路：
//! 1. 连接配置：[`config::ComfyConfig`]（base_url + 可选 Bearer token + 轮询参数）；
//! 2. 原生 API 客户端：[`client::ComfyClient`]（system_stats / prompt / history / upload / view）；
//! 3. 实例工作流发现：[`discovery`]（V2 列表 + V1 降级，`%2F` 编码读取）；
//! 4. 工作流导入：[`convert`]（API 格式校验、api_key 脱敏、落盘）与 [`uiconv`]
//!    （UI→API 转换，golden 差分测试对齐参考行为）；
//! 5. 本地模型清单：[`models`]（扫描 workflows 目录 → 模型条目 + 模态推断）；
//! 6. 统一执行：[`execute`]（标准参数识别 + 寻址覆盖 → 上传 → 提交 → 轮询终态 → 产物归档）。
//!
//! 设计依据：`docs/ava-server/modules/comfy/comfyui-tool-integration-design.md`（v2，关键契约经本机
//! 实例实测验证，见 `experiments/comfyui/`）。

pub mod catalog;
pub mod client;
pub mod config;
pub mod convert;
pub mod discovery;
pub mod error;
pub mod execute;
pub mod graph;
pub mod history;
pub mod models;
pub mod uiconv;

pub use catalog::{build_param_catalog, CatalogParam, MediaType, ParamKind, ScalarKind};
pub use client::{ComfyClient, UploadedImage};
pub use config::ComfyConfig;
pub use convert::{
    detect_format, import_workflow, sanitize_model_name, ImportReport, UiToApiConverter,
    WorkflowFormat,
};
pub use discovery::InstanceWorkflow;
pub use error::{ComfyError, ConnectFailure};
pub use execute::{
    coerce_string_number, json_type_label, run_named, run_workflow, ArchivedOutput, MediaInput,
    NamedMedia, NamedValue, ProgressFn, RunRequest, RunResult,
};
pub use history::{
    collect_outputs, execution_error, terminal_status, ExecutionFailure, OutputFile, OutputKind,
    TerminalStatus,
};
pub use models::{scan_workflows_dir, ComfyWorkflowModel, ModelModality};
pub use uiconv::ui_to_api;
