//! 工具端口。
//!
//! trait 方法显式返回 `BoxFuture`（禁 `#[async_trait]`）：端口以
//! `Arc<dyn AgentTool>` 注入，dyn 兼容要求返回类型具名；实现方在实现体内用
//! `Box::pin(async move { ... })` 满足契约即可。

use std::sync::Arc;

use ava_providers::{ContentBlock, ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::config::ToolExecutionMode;

/// 工具结果 presentation 声明（meta 声明制，设计 §6.1-3 / S7）：工具自带展示
/// 载荷，由工具在**成功**路径声明进 `AgentToolResult.details` 的 `presentation`
/// 键（数组，序列化形态 `{"type": "<snake_case>", ...}`，与 [`ToolPresentation`]
/// 1:1）；宿主按声明派生领域事件/用量归集，不再特判工具名（对齐 dsh
/// `tool/result.meta` opaque 透传——声明即意图，失败/被拒结果无声明不触发）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolPresentation {
    /// Todo 清单整表快照（→ `todo_updated`，前端任务面板实时刷新）。
    Todos { todos: Vec<serde_json::Value> },
    /// 交付文件宣告（→ `deliverables_presented`；`turn_uuid` 信封由宿主补齐，
    /// 坐标为 `{path, display, description?}` 形态）。
    Deliverables { files: Vec<serde_json::Value> },
    /// 子代理委派完成（→ `subagent_done`；`agent_id` 供前端并发收尾精确归位）。
    SubagentDone { label: String, result: String, agent_id: Option<String> },
    /// 后台任务创建（→ `task_created`）。
    TaskCreated { task_id: String, kind: String },
    /// 后台任务终态（→ `task_end`；2/3 态模型——outcome = completed / failed，
    /// 终态携带原因；`error` 仅 failed 携带）。
    TaskEnd { task_id: String, outcome: String, error: Option<String> },
    /// 子代理用量归集（无事件；折算进主 run 用量累计与 goal 预算口径）。
    SubagentUsage { input_tokens: u64, output_tokens: u64, cost_usd: f64 },
}

/// 工具执行结果：`content` 给模型（文本与图片块混排），
/// `details` 给 UI/日志。
#[derive(Debug, Clone, PartialEq)]
pub struct AgentToolResult {
    pub content: Vec<ContentBlock>,
    pub details: serde_json::Value,
    /// 请求整批终止：仅当**整批**工具结果全部 `terminate` 才提前结束 run
    /// （`before_tool_call` 阻断与 `after_tool_call` 覆写均可置位）。
    pub terminate: bool,
    /// 本结果引入的新工具名：自该 transcript 点起
    /// 可用；runner 在工具批次落定后经宿主解析追加进 context.tools，未知名忽略。
    pub added_tool_names: Vec<String>,
}

impl AgentToolResult {
    /// 附带 presentation 声明：把声明写入 `details` 的 `presentation` 键
    /// （数组形态；已有同键覆盖——声明由工具本次执行全量给出）。
    pub fn with_presentation(mut self, declarations: Vec<ToolPresentation>) -> Self {
        self.details["presentation"] = serde_json::to_value(declarations).unwrap_or_default();
        self
    }

    /// 单文本结果。
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text { text: text.into() }],
            details: serde_json::Value::Null,
            terminate: false,
            added_tool_names: Vec::new(),
        }
    }

    /// 文本 + 附带图片结果：图片以 [`ContentBlock::Image`]（data URL）块追加进
    /// content，经 convert_to_llm 压平进 `ToolResultContentBlock.images` 下发。
    pub fn text_with_images(text: impl Into<String>, images: Vec<String>) -> Self {
        let mut result = Self::text(text);
        result.content.extend(images.into_iter().map(|image_url| ContentBlock::Image { image_url }));
        result
    }
}

/// 工具执行失败：由 loop 统一转为 `is_error = true` 的 toolResult
/// （抛错而非返回错误内容）。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolFailure {
    pub message: String,
}

impl ToolFailure {
    pub fn message(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

/// 工具执行进度（部分结果），经 `execute` 的 update 回调流出。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolPartial {
    pub text: String,
}

/// 工具执行进度回调（owned 同步闭包）：owned 形态保证实现方 future 可 Send
///（借用 `&dyn Fn` 非 Sync 会被 future 捕获破坏 Send）；每次调用构造一次。
pub type ToolProgressFn = Arc<dyn Fn(ToolPartial) + Send + Sync>;

/// 工具执行端口。loop 对具体工具零依赖。
pub trait AgentTool: Send + Sync {
    /// 下发 LLM 的工具定义。
    fn definition(&self) -> ToolDefinition;

    /// UI 显示名；默认取工具名。
    fn label(&self) -> String {
        self.definition().name
    }

    /// 激活时渲染进 system prompt「Available tools」分节的一行简介；
    /// `None` 则该分节省略本工具。
    fn prompt_snippet(&self) -> Option<String> {
        None
    }

    /// 激活时追加进 system prompt「Guidelines」分节的 bullets。
    fn prompt_guidelines(&self) -> Vec<String> {
        Vec::new()
    }

    /// 审批元数据（注册表条目与审批桥权限评估用）；默认低风险免审批。
    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::default()
    }

    /// 参数兼容 shim：LLM 原始参数在执行前
    /// 归一化（preflight 阶段调用）；默认恒等。
    fn prepare_arguments(&self, arguments: serde_json::Value) -> serde_json::Value {
        arguments
    }

    /// 覆写全局执行模式；`None` 表示跟随全局配置。
    fn execution_mode(&self) -> Option<ToolExecutionMode> {
        None
    }

    /// 执行工具。
    ///
    /// - `cancel`：协作式取消令牌；实现方应周期性检查并及时返回
    ///   `Err(ToolFailure)`（loop 层不强制打断工具 future）。
    /// - `update`：进度流回调；落定后的调用会被 loop 忽略。
    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>>;
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
