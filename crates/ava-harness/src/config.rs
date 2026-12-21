//! 循环配置：执行模式、轮数上限与钩子集。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use ava_providers::{ReasoningEffort, ThinkingConfig};

use crate::hooks::{ConvertToLlm, LoopHooks};
use crate::listener::Listener;

/// 工具执行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionMode {
    /// 并行执行（默认）：preflight 按序、放行调用并发跑。
    #[default]
    Parallel,
    /// 顺序执行：逐个调用，逐个落盘。
    Sequential,
}

/// 主循环配置。
///
/// 工具集不在 config 里（挂 [`crate::context::AgentContext`]）；`model` 与整体
/// 上下文可被 `prepare_next_turn` 钩子在轮间覆写。
#[derive(Clone)]
pub struct LoopConfig {
    /// 模型名（可含 `provider:` 前缀，由 provider 适配层解析）。
    pub model: String,
    /// 裸模型是否具备视觉输入能力（来自 `ResolvedModel.vision`，请求级图片
    /// 门控来源：非视觉模型的请求视图含图片块时 fail-loud，不发请求——对齐
    /// dsh `UNSUPPORTED_CONTENT`）。缺省 `true`：无模型元数据时保守放行。
    pub vision: bool,
    /// 每次请求的最大输出 token。
    pub max_tokens: u32,
    /// 流式 usage 回传开关（per-route 兼容性声明，透传至
    /// `MessageRequest::stream_usage`）；缺省 true。
    pub stream_usage: bool,
    /// 采样温度覆盖（编排节点等运行时定制）；`None` 用 provider/模型默认。
    pub temperature: Option<f32>,
    /// 核采样阈值覆盖；`None` 不下发（用模型默认）。
    pub top_p: Option<f32>,
    /// Top-K 采样覆盖；`None` 不下发（用模型默认）。
    pub top_k: Option<u32>,
    pub tool_execution: ToolExecutionMode,
    /// 生效步上限（宿主装配时算好，如 goal 续轮闸门 or 基础上限——策略合成
    /// 留在宿主，内核不感知 goal）：仅有工具调用的步计数，达上限即停（优先
    /// 于插话续步）；`None` 表示不限制。
    pub max_tool_steps: Option<u32>,
    /// 思考模式开关覆盖；`None` 不干预（跟随模型默认）。
    pub thinking: Option<ThinkingConfig>,
    /// 思考强度档位覆盖；`None` 不干预（`Off` 为显式关闭，语义不同）。
    pub reasoning_effort: Option<ReasoningEffort>,
    /// 模型级推理档位声明（档位 → 线协议拼写，见 `MessageRequest::reasoning_efforts`）；
    /// `None` = 枚举名透传。由模型 caps 经装配层填充。
    pub reasoning_efforts: Option<BTreeMap<ReasoningEffort, String>>,
    /// 思考开关的线协议形态（per-route，ADR-001，透传至
    /// `MessageRequest::thinking_format`）；`None` → 渲染层按 DeepSeek 形态。
    pub thinking_format: Option<ava_providers::ThinkingFormat>,
    /// 请求级重试预算：`request_error` 瀑布判 `Retry` 时的重试上限（对齐 onion
    /// `max_retries`）。默认 0 = 错误进流直接收口（流级重试由 [`crate::stream::
    /// LlmStream`] 内部承担，见 `AgentEvent::ProviderRetrying`）。
    pub max_retries: u32,
    /// listener 装配入口（阶段2 双轨，对齐 onion `Kernel::freeze_listeners`）：
    /// 与 [`LoopHooks`] 并存——瀑布 `listeners[0]` 最外层，终端为既有 hooks 行为；
    /// 全部事件经 wrapped sink 同步扇出 `on_event`（宿主落盘先行）。空 = 零开销直连。
    pub listeners: Vec<Arc<dyn Listener>>,
    pub hooks: LoopHooks,
}

impl LoopConfig {
    /// 最小配置：模型 + 必需的 `convert_to_llm` 钩子，其余取默认值。
    pub fn new(model: impl Into<String>, convert_to_llm: ConvertToLlm) -> Self {
        Self {
            model: model.into(),
            vision: true,
            // 输出预留缺省 32768：旧默认 4096 在开思考模型上会被 thinking
            // 整段烧光，正文零产出且以 Length 静默收场（无 content、无工具
            // 调用，用户无从感知）。装配层有模型元数据（max_output_tokens）
            // 时由宿主覆盖此值。
            max_tokens: 32 * 1024,
            stream_usage: true,
            temperature: None,
            top_p: None,
            top_k: None,
            tool_execution: ToolExecutionMode::Parallel,
            max_tool_steps: None,
            thinking: None,
            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            max_retries: 0,
            listeners: Vec::new(),
            hooks: LoopHooks::new(convert_to_llm),
        }
    }
}

impl std::fmt::Debug for LoopConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoopConfig")
            .field("model", &self.model)
            .field("tool_execution", &self.tool_execution)
            .field("max_tool_steps", &self.max_tool_steps)
            .field("temperature", &self.temperature)
            .field("thinking", &self.thinking)
            .field(
                "reasoning_effort",
                &self
                    .reasoning_effort
                    .map(ava_providers::ReasoningEffort::as_str),
            )
            .finish_non_exhaustive()
    }
}
