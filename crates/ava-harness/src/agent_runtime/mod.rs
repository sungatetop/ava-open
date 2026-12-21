//! `agent_runtime` — 一等 Agent 运行时门面（演进方案 §3.4，S1 最小版）。
//!
//! runner 是 turn engine（六要素装配留给宿主）；本模块把「definition + 用户输入
//! → 执行结果」收敛为一等门面：模型解析（[`ProviderResolver`] 端口）、工具面
//! （[`ToolSource`] 端口）、上下文/配置装配、复合事件汇（[`sink`]）与结果聚合
//! （[`AgentOutput`]）统一在此，宿主只保留业务增强（审批/配额/隔离等）。
//!
//! 端口注入（D2）：harness 不感知 server 的 Router/注册表——生产由 server 实现
//! 端口注入，测试/嵌入场景用 mock 直注。`journal`/`broadcaster` 端口随 S2/S3
//! 落地（JournalWriter / BroadcasterPort）后进入 [`AgentDeps`]。
//!
//! 与方案草案的偏差：模型解析产物显式化——[`AgentInput::resolved`] 允许宿主
//! 直传（server 宿主需在 run 前用解析产物预装配压缩管线），`None` 时门面经
//! [`ProviderResolver`] 端口自行解析（`input.model` > `definition.model` >
//! resolver 默认）。

pub mod inbox;
pub mod sink;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use ava_providers::{ModelCapabilities, ReasoningEffort, ThinkingConfig, ThinkingFormat};

use crate::agents::{extract_structured_output, AgentDefinition};
use crate::config::{LoopConfig, ToolExecutionMode};
use crate::context::AgentContext;
use crate::error::LoopError;
use crate::hooks::{ConvertToLlm, LoopHooks, default_convert_to_llm};
use crate::listener::Listener;
use crate::message::AgentMessage;
use crate::runner::run_agent_loop;
use crate::stream::LlmStream;
use crate::tool::AgentTool;

pub use inbox::{InboxError, Partition, StatefulInbox, INBOX_CAPACITY};
pub use sink::{
    emit_progress, sink_chain, snapshot, ProgressCallback, ProgressHook, ProgressSnapshot,
    ProgressState, ToolFlash,
};

/// 已解析模型产物（[`ProviderResolver`] 端口产物）：门面运行所需的最小集。
/// server 侧扩展产物（Provider 实例、provider 名等）留在 `ResolvedProvider`，
/// 由宿主在预装配时另行取用。
#[derive(Clone)]
pub struct ResolvedModel {
    /// LLM 流端口（请求内不变，`prepare_next_turn` 亦不换流）。
    pub llm: Arc<dyn LlmStream>,
    /// 剥掉 `provider:` 前缀的裸模型名（进 `LoopConfig.model`）。
    pub bare_model: String,
    /// 裸模型是否具备视觉能力（工具面门控来源）。
    pub vision: bool,
    /// 模型管理配置的能力（含 `context_window_output` → max_tokens 覆盖）；
    /// 无模型条目时为 `None`。
    pub capabilities: Option<ModelCapabilities>,
}

/// 模型解析端口（D2）：模型名（`None` = 宿主默认）→ 已解析产物。
pub trait ProviderResolver: Send + Sync {
    fn resolve(&self, model: Option<&str>) -> Result<ResolvedModel, String>;
}

/// [`ToolSource::tools_for`] 的返回 future 形态（dyn 兼容装箱）。
pub type ToolSourceFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<Arc<dyn AgentTool>>, String>> + Send + 'a>>;

/// 工具面端口（D2）：定义 → 工具实例面。异步返回（`Pin<Box<dyn Future>>`，
/// 对齐 `SubAgentHost` 的 dyn 兼容形态）：动态注册（MCP 等）的装配可能需要
/// await。
pub trait ToolSource: Send + Sync {
    fn tools_for<'a>(
        &'a self,
        def: Option<&'a AgentDefinition>,
        resolved: &'a ResolvedModel,
    ) -> ToolSourceFuture<'a>;
}

/// 门面依赖端口集合（D2）。
///
/// `tools` 可选：宿主若经 [`AgentInput::tools`] 直传工具面（主会话按会话态构建
/// 的 registry 等），无需实现 [`ToolSource`]；二者皆缺时 `run`/`drive` 返回
/// [`AgentRunError::Tools`]。
pub struct AgentDeps {
    pub provider: Arc<dyn ProviderResolver>,
    pub tools: Option<Arc<dyn ToolSource>>,
}

/// 运行输入。
pub struct AgentInput {
    /// 用户输入（单条 prompt，内核包装为首轮 user 消息）。
    pub prompt: String,
    /// 宿主预构造的首轮消息（meta 注入段 + 主输入 + 附件引用等）。非空时
    /// **替代** `prompt` 分支（有状态 inbox 的 `claim_open` 仍优先）。
    pub opening: Vec<AgentMessage>,
    /// 续跑模式（对齐 `run_agent_loop_continue`）：`true` 时不注入任何新输入
    /// （`opening` / `prompt` 均忽略），直接以 `history`（或实例持有上下文）
    /// 的末条非 assistant 消息续跑一轮；末条为 assistant 或历史为空由内核
    /// 违约报错（`AgentRunError::Loop`）。
    pub resume: bool,
    /// 直传工具面（C2）：`Some` 时跳过 [`ToolSource`] 端口装配，以此为准；
    /// `None` 时经 `AgentDeps.tools` 装配。
    pub tools: Option<Vec<Arc<dyn AgentTool>>>,
    /// 起始历史（resume 水合；空 = fresh）。
    pub history: Vec<AgentMessage>,
    /// 系统提示词完整覆盖（宿主已拼装 environment/汇报要求等分节）；
    /// `None` = `definition.system_prompt`。
    pub system_prompt: Option<String>,
    /// 模型覆盖（仅在门面内解析时消费：`resolved: None` 路径）。
    pub model: Option<String>,
    /// 最大输出 token；`None` 用模型元数据 `context_window_output`，再 `None`
    /// 用 `LoopConfig` 默认（32768）。
    pub max_tokens: Option<u32>,
    /// agent 层 `max_turns` 语义 → 内核生效步上限（`max_tool_steps`）。
    pub max_turns: Option<u32>,
    /// 装配后逐项覆盖 [`LoopConfig`]（C3；`hooks` 除外，走 [`AgentInput::hooks`]）。
    pub config_overrides: Option<ConfigOverrides>,
    /// 是否提取结构化（JSON）输出（`AgentOutput::structured`）。
    pub structured_output: bool,
    /// 宿主钩子（审批桥/压缩/请求快照等；`LoopHooks::new` 构造后按需覆盖）。
    /// `convert_to_llm` 默认由门面提供（`basic_convert_to_llm`，见 [`AgentInput`]
    /// 的 `Default` 实现）；仅在需要自定义 `AgentMessage → LLM` 转换时覆盖。
    pub hooks: LoopHooks,
    /// 取消令牌（宿主级联子令牌）。
    pub cancel: CancellationToken,
    /// 链首额外汇（落盘桥等；聚合汇固定在链尾，见 [`sink::sink_chain`]）。
    pub sinks: Vec<crate::event::EventSink>,
    /// 进度回调（节流发射 [`crate::agents::SubAgentProgress`]；`None` = 不收集）。
    pub progress: Option<ProgressHook>,
    /// 直传解析产物（宿主预装配需要产物时）；`None` = 门面内解析。
    pub resolved: Option<ResolvedModel>,
}

impl Default for AgentInput {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            opening: Vec::new(),
            resume: false,
            tools: None,
            history: Vec::new(),
            system_prompt: None,
            model: None,
            max_tokens: None,
            max_turns: None,
            config_overrides: None,
            structured_output: false,
            // `convert_to_llm` 由门面默认提供（[`LoopHooks::default`] 用
            // `default_convert_to_llm`）；调用者仅在需要自定义 AgentMessage→LLM
            // 转换或审批/压缩钩子时覆盖 `hooks`。
            hooks: LoopHooks::default(),
            cancel: CancellationToken::new(),
            sinks: Vec::new(),
            progress: None,
            resolved: None,
        }
    }
}

/// 配置覆盖（C3）：门面装配 [`LoopConfig`] 后的逐项覆盖，`None` 字段保留门面
/// 定型值。`hooks` 不在覆盖范围（由 [`AgentInput::hooks`] 承载）。
///
/// 用途：宿主在门面输入上无法表达的定制（采样参数、思考档位、`listeners` 等）
/// 经此注入，避免相关字段回落 [`LoopConfig`] 默认值造成行为漂移。
#[derive(Clone, Default)]
pub struct ConfigOverrides {
    pub model: Option<String>,
    pub vision: Option<bool>,
    pub max_tokens: Option<u32>,
    pub stream_usage: Option<bool>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub tool_execution: Option<ToolExecutionMode>,
    pub max_tool_steps: Option<u32>,
    pub thinking: Option<ThinkingConfig>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub reasoning_efforts: Option<BTreeMap<ReasoningEffort, String>>,
    pub thinking_format: Option<ThinkingFormat>,
    pub max_retries: Option<u32>,
    pub listeners: Option<Vec<Arc<dyn Listener>>>,
}

impl ConfigOverrides {
    /// 逐项应用（`Some` 覆盖，`None` 保留）。
    pub fn apply(self, config: &mut LoopConfig) {
        if let Some(v) = self.model {
            config.model = v;
        }
        if let Some(v) = self.vision {
            config.vision = v;
        }
        if let Some(v) = self.max_tokens {
            config.max_tokens = v;
        }
        if let Some(v) = self.stream_usage {
            config.stream_usage = v;
        }
        if let Some(v) = self.temperature {
            config.temperature = Some(v);
        }
        if let Some(v) = self.top_p {
            config.top_p = Some(v);
        }
        if let Some(v) = self.top_k {
            config.top_k = Some(v);
        }
        if let Some(v) = self.tool_execution {
            config.tool_execution = v;
        }
        if let Some(v) = self.max_tool_steps {
            config.max_tool_steps = Some(v);
        }
        if let Some(v) = self.thinking {
            config.thinking = Some(v);
        }
        if let Some(v) = self.reasoning_effort {
            config.reasoning_effort = Some(v);
        }
        if let Some(v) = self.reasoning_efforts {
            config.reasoning_efforts = Some(v);
        }
        if let Some(v) = self.thinking_format {
            config.thinking_format = Some(v);
        }
        if let Some(v) = self.max_retries {
            config.max_retries = v;
        }
        if let Some(v) = self.listeners {
            config.listeners = v;
        }
    }
}

/// 运行输出（聚合口径统一，三宿主共享）。
#[derive(Debug, Clone)]
pub struct AgentOutput {
    /// 最后一条非空 assistant 正文（thinking 模型空白末轮不污染结果）。
    pub output: String,
    /// 结构化输出提取（仅 `structured_output` 时）。
    pub structured: Option<Value>,
    pub reason: crate::event::TurnReason,
    /// 全程新增消息（prompt + assistant/toolResult）。
    pub messages: Vec<AgentMessage>,
    pub tool_count: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// 溢出自愈已发生（`TurnReason::Error` 中的 prompt_too_long 收尾经运行时
    /// 窗口覆盖 + 强制压缩 + 续跑恢复）；宿主据此落盘可观测事件。
    pub overflow_recovered: bool,
}

/// 门面运行错误：解析/工具面装配失败或内核前置条件违约（模型/传输失败不走
/// 此类型——按错误进流契约编码为 assistant 收尾）。
#[derive(Debug, Error)]
pub enum AgentRunError {
    #[error("model resolve failed: {0}")]
    Resolve(String),
    #[error("tool source failed: {0}")]
    Tools(String),
    #[error(transparent)]
    Loop(#[from] LoopError),
}

/// 一等 Agent 运行时：定义 + 用户输入 → 执行结果。
///
/// S2 起为**有状态 driver**（对齐 dsh `ReactLoopAgent`）：持有 [`StatefulInbox`]
/// 与生命周期 [`Phase`] 状态机，run 收口后 driver 不散场，可经
/// [`AgentRuntime::steer`]/[`AgentRuntime::followup`]/[`AgentRuntime::inject`]
/// 唤醒续跑。`run` 保持单次 run 返回 [`AgentOutput`] 的兼容语义。
pub struct AgentRuntime {
    def: Option<AgentDefinition>,
    deps: AgentDeps,
    /// 有状态双分区 inbox（driver 持有；`None` = 未启用有状态驱动）。
    inbox: Option<StatefulInbox>,
    /// 生命周期状态机（`&self` 跨 await 更新，用内部可变性）。
    phase: std::sync::Mutex<Phase>,
    /// 当前运行上下文（实例持有，对齐 coworker `TurnEngine.self.messages`）：
    /// 首次 `run` 从 `input.history` 水合，后续 run 复用（`history` 为空 = 继续
    /// 持有上下文）；`run_agent_loop` 结果写回。续跑/压缩/查询基于此持有上下文，
    /// 外部不再每次传完整 history。
    context: std::sync::Mutex<Option<AgentContext>>,
    /// 压缩装配（`None` = 未启用压缩）：工厂首次 `run` 调用一次并缓存 strategy，
    /// 后续 run 复用同一实例——压缩边界跨 run 存活（§6.3）。
    compaction: Option<CompactionState>,
    /// 溢出自愈重试上限（对齐 dsh compaction-basic `maxOverflowRetries`，
    /// 默认 1 = 最多一次压缩续跑；0 = 关闭自愈）。
    overflow_retries: u32,
}

/// 门面压缩装配状态：工厂（宿主注入端口）+ 首次 run 构造后缓存的策略。
struct CompactionState {
    factory: CompactionFactory,
    strategy: std::sync::Mutex<Option<Arc<crate::compaction::CompactionStrategy>>>,
}

/// 门面装配压缩时提供给宿主工厂的输入（模型解析 / 配置定型后的最小集）。
pub struct CompactionInput<'a> {
    /// 已解析模型产物（含 llm 流，供 `ProviderSummarizer` 构造；`bare_model`
    /// 作阈值派生 / 占比换算分母）。
    pub resolved: &'a ResolvedModel,
    /// 已定型的 LoopConfig（含 `max_tokens`，供 output_reserve 等参考）。
    pub config: &'a LoopConfig,
    /// 与 run 同源的取消令牌。
    pub cancel: &'a CancellationToken,
}

/// 压缩装配工厂端口：宿主据此注入 emit/persist/ws_root/runtime_ctx 等
/// 宿主相关端口，构造完整的 [`CompactionStrategy`] 返回（门面负责挂 hook，
/// 并在首次 run 后缓存复用）。
pub type CompactionFactory =
    Box<dyn Fn(CompactionInput<'_>) -> Arc<crate::compaction::CompactionStrategy> + Send + Sync>;

/// driver 生命周期状态（对齐 dsh `Phase`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle { last_turn: u32 },
    Running { turn: u32, step: u32, wake_requested: bool },
}

impl AgentRuntime {
    /// 以端口依赖构造（定义经 [`AgentRuntime::with_definition`] 附带，可选）。
    pub fn new(deps: AgentDeps) -> Self {
        Self {
            def: None,
            deps,
            inbox: Some(StatefulInbox::new()),
            phase: std::sync::Mutex::new(Phase::Idle { last_turn: 0 }),
            context: std::sync::Mutex::new(None),
            compaction: None,
            overflow_retries: 1,
        }
    }

    /// 附带智能体定义（工具面门控与提示词回退来源）。
    pub fn with_definition(mut self, def: AgentDefinition) -> Self {
        self.def = Some(def);
        self
    }

    /// `with_compaction` 启用运行时内置压缩：注入装配工厂（`CompactionInput` →
    /// [`CompactionStrategy`]）。首次 `run` 调用工厂构造并缓存，后续 run 复用
    /// 同一实例（压缩边界跨 run 存活）。宿主在工厂内注入 emit/persist/ws_root/
    /// runtime_ctx 等宿主相关端口（harness 不感知这些宿主细节），典型实现：
    ///
    /// ```ignore
    /// AgentRuntime::new(deps).with_compaction(Box::new(|input| {
    ///     Arc::new(CompactionStrategy::new(
    ///         CompactionConfig { model: input.resolved.bare_model.clone(), ..Default::default() },
    ///         Arc::new(ProviderSummarizer::new(input.resolved.llm.clone(), input.resolved.bare_model.clone())),
    ///         input.cancel.clone(), emit, persist, 0, ws_root, runtime_ctx,
    ///         static_resolver(),
    ///     ))
    /// }))
    /// ```
    pub fn with_compaction(mut self, factory: CompactionFactory) -> Self {
        self.compaction = Some(CompactionState {
            factory,
            strategy: std::sync::Mutex::new(None),
        });
        self
    }

    /// 溢出自愈重试上限（需 `with_compaction` 启用；默认 1，0 = 关闭）。命中
    /// `prompt_too_long` 收尾时：运行时解析真值窗口 → `set_window_override` →
    /// 弹出错误 assistant → 强制压缩 → 续跑重试（对齐 dsh compaction-basic
    /// 的 request-error 恢复语义）。
    pub fn with_overflow_retries(mut self, retries: u32) -> Self {
        self.overflow_retries = retries;
        self
    }

    /// 禁用有状态 inbox（纯单次 run 门面，测试/嵌入场景）。
    pub fn without_inbox(mut self) -> Self {
        self.inbox = None;
        self
    }

    pub fn definition(&self) -> Option<&AgentDefinition> {
        self.def.as_ref()
    }

    /// 有状态 inbox 句柄（投递消息 / 订阅唤醒）。
    pub fn inbox(&self) -> Option<&StatefulInbox> {
        self.inbox.as_ref()
    }

    /// 轮内插话（next-step + 唤醒）：本轮下一个被接纳的 step 领取。
    pub fn steer(&self, message: AgentMessage) -> Result<(), InboxError> {
        match &self.inbox {
            Some(inbox) => inbox.steer(message),
            None => Err(InboxError::Full("next-step", INBOX_CAPACITY)),
        }
    }

    /// 排队成轮（next-turn + 唤醒）：本轮结束后独立成轮。
    pub fn followup(&self, message: AgentMessage) -> Result<(), InboxError> {
        match &self.inbox {
            Some(inbox) => inbox.followup(message),
            None => Err(InboxError::Full("next-turn", INBOX_CAPACITY)),
        }
    }

    /// next-step 不唤醒：等下一个被接纳的 step。
    pub fn inject(&self, message: AgentMessage) -> Result<(), InboxError> {
        match &self.inbox {
            Some(inbox) => inbox.inject(message),
            None => Err(InboxError::Full("next-step", INBOX_CAPACITY)),
        }
    }

    /// 当前生命周期状态。
    pub fn phase(&self) -> Phase {
        *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 等待空闲（事件驱动，替代轮询）：挂起至当前 run 收口。
    ///
    /// 有状态驱动下为单飞行轮（对齐 dsh 单会话单飞行轮）：`run` 同步占用
    /// driver，外部投递（[`AgentRuntime::steer`] 等）唤醒后续跑。此 API 供
    /// 异步宿主在驱动循环中等待「当前 run 收口 / 被唤醒」。
    pub async fn when_idle(&self) {
        // 单飞行轮下 run 收口即空闲；等待下一次唤醒（有投递时）。
        if let Some(inbox) = &self.inbox {
            inbox.notified().await;
        }
    }

    /// 唤醒一个挂起的常驻驱动（`drive` 的 inbox 空挂起）。
    ///
    /// 宿主在**自己的权威队列**（如 session_run 的 `SteeringQueue`）投递后调用
    /// 本方法，使门面常驻驱动脱离挂起、回到循环顶重新装配/续跑——避免消息
    /// 双写（宿主队列 + 门面 inbox）。与 [`AgentRuntime::followup`]/[`steer`]
    /// 的「投递 + 唤醒」不同，本方法仅唤醒、不投递（消息已在宿主队列）。
    pub fn notify(&self) {
        if let Some(inbox) = &self.inbox {
            inbox.notify();
        }
    }

    /// 解析有效模型（委托 [`ProviderResolver`] 端口；宿主预装配复用同一入口）。
    pub fn resolve(&self, model: Option<&str>) -> Result<ResolvedModel, String> {
        self.deps.provider.resolve(model)
    }

    /// 查询当前上下文用量（委托策略 `measure`；未装配压缩或未构造策略时
    /// 返回 `None`）。信息获取经命令接口，不暴露 `CompactionStrategy` 句柄。
    pub fn context_usage(&self) -> Option<crate::compaction::TokenMeasurement> {
        let strategy = self.compaction_strategy()?;
        strategy.measure()
    }

    /// 手动压缩（对齐 dsh `compactNow` / coworker `_compact_now`）：对实例持有
    /// 上下文执行全量折叠，成功返回摘要文本。经命令接口触发，不暴露策略句柄。
    pub async fn compact_context(&self) -> Option<String> {
        let strategy = self.compaction_strategy()?;
        let messages = {
            let guard = self
                .context
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.as_ref().map(|c| c.messages.clone()).unwrap_or_default()
        };
        strategy.compact_now(&messages).await
    }

    /// 自动压缩开关（读取策略当前 enabled 状态：`None` = 未装配压缩）。
    pub fn auto_compact_enabled(&self) -> Option<bool> {
        self.compaction_strategy().map(|s| s.enabled())
    }

    /// 设置自动压缩开关（经命令接口，不暴露策略句柄）。
    pub fn set_auto_compact(&self, enabled: bool) {
        if let Some(strategy) = self.compaction_strategy() {
            strategy.set_enabled(enabled);
        }
    }

    /// 已装配压缩策略句柄（`with_compaction` 且已构造后）；未装配或未 run 过时
    /// 为 `None`。仅供命令接口内部委托，不向外部暴露。
    fn compaction_strategy(&self) -> Option<Arc<crate::compaction::CompactionStrategy>> {
        self.compaction.as_ref().and_then(|state| {
            state
                .strategy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    /// 写回实例持有上下文（短临界区，锁不跨 await）。
    fn write_back_context(&self, context: AgentContext) {
        let mut guard = self
            .context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(context);
    }

    /// 直接接收用户输入执行。
    #[tracing::instrument(name = "agent_runtime_run", skip_all, fields(bare_model = %resolved_model_bare(&input)))]
    pub async fn run(&self, input: AgentInput) -> Result<AgentOutput, AgentRunError> {
        let AgentInput {
            prompt,
            opening: input_opening,
            resume,
            tools: input_tools,
            history,
            system_prompt,
            model,
            max_tokens,
            max_turns,
            config_overrides,
            structured_output,
            hooks,
            cancel,
            sinks,
            progress,
            resolved,
        } = input;

        // 1. 有效模型：直传优先；否则端口解析（input.model > def.model > 默认）。
        let resolved = match resolved {
            Some(r) => r,
            None => {
                let model = model.or_else(|| self.def.as_ref().and_then(|d| d.model.clone()));
                self.deps.provider.resolve(model.as_deref()).map_err(AgentRunError::Resolve)?
            }
        };

        // 2. 工具面：直传优先（C2，宿主按会话态构建的 registry），否则经
        //    `ToolSource` 端口装配；二者皆缺为装配错误。
        let tools = resolve_tools(input_tools, &self.deps, self.def.as_ref(), &resolved).await?;

        // 3. 上下文 + 配置（指南 §3.2–§3.3 装配样板成为唯一实现）。
        //    实例持有上下文（对齐 coworker self.messages）：首次 run 从 history
        //    水合，后续 run 复用（history 为空 = 继续持有上下文）。system_prompt
        //    与 tools 在每次 run 重新定型（模型/工具面可能变化）。
        //    用短临界区取出持有上下文（`std::mem::take`），在局部 `held` 上运行
        //    （锁不跨 await，见 clippy await-holding-lock），run 收口后写回。
        let mut held = {
            let mut guard = self
                .context
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = guard.get_or_insert_with(AgentContext::new);
            if !history.is_empty() {
                // 显式提供 history：重新水合（resume / 宿主显式重建场景）。
                slot.messages = history;
            }
            slot.system_prompt =
                system_prompt.or_else(|| self.def.as_ref().map(|d| d.system_prompt.clone()));
            slot.tools = tools;
            std::mem::take(slot)
        };
        let mut config = LoopConfig::new(resolved.bare_model.clone(), hooks.convert_to_llm.clone());
        config.vision = resolved.vision;
        config.max_tokens = max_tokens
            .or_else(|| resolved.capabilities.as_ref().and_then(|c| c.context_window_output))
            .unwrap_or(config.max_tokens);
        config.max_tool_steps = max_turns;
        // 配置覆盖（C3）：宿主显式定制优先于上述推断值。
        if let Some(overrides) = config_overrides {
            overrides.apply(&mut config);
        }
        // 有状态驱动：宿主未显式提供 inbox 端口时，挂上 driver 持有的
        // StatefulInbox（实现 `Inbox` 端口，runner 消费零改动）。
        let hooks_inbox = hooks.inbox.clone();
        config.hooks = hooks;
        if hooks_inbox.is_none() {
            if let Some(stateful) = &self.inbox {
                config.hooks.inbox = Some(Arc::new(stateful.clone()) as Arc<dyn crate::inbox::Inbox>);
            }
        }

        // 3.5 压缩装配：门面启用压缩时，首次 run 调用宿主工厂构造
        // CompactionStrategy 并缓存，后续 run 复用（压缩边界跨 run 存活）；
        // 每次 run 将其 hook() 挂 transform_context（§6.3，与宿主已挂的注入钩子
        // **组合**：策略在内层，宿主注入在外层）。
        if let Some(state) = &self.compaction {
            let mut guard = state.strategy.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_none() {
                *guard = Some((state.factory)(CompactionInput {
                    resolved: &resolved,
                    config: &config,
                    cancel: &cancel,
                }));
            }
            if let Some(strategy) = guard.as_ref() {
                mount_compaction_context(&mut config, strategy.hook());
            }
            drop(guard);
        }

        // 4. 事件链：额外汇 → 聚合 + 进度（S2 起链首扩展 JournalWriter/Broadcaster）。
        let state = Arc::new(std::sync::Mutex::new(ProgressState::default()));
        let sink = sink_chain(sinks, Arc::clone(&state), progress.clone());

        // 5. 空闲唤醒开轮（对齐 dsh kick / onion Kernel::run）：prompt 为空时，
        //    若 inbox 有 next-turn 或唤醒标志置位，则从有状态 inbox 拉取首轮
        //    批次；皆空则不开轮（driver 保持 Idle）。宿主预构造的首轮消息
        //    （`input.opening`）优先于 `prompt`（C1）。续跑模式（`resume`）不
        //    注入任何新输入，开轮判断整体跳过。
        let mut opening: Vec<AgentMessage> = Vec::new();
        if !resume {
            if let Some(stateful) = &self.inbox {
                if let Some(message) = stateful.claim_open() {
                    opening.push(message);
                }
                let wakeup = stateful.take_wakeup();
                if opening.is_empty() && wakeup {
                    opening.extend(stateful.drain_next_step());
                }
                if opening.is_empty() && !input_opening.is_empty() {
                    opening = input_opening;
                } else if opening.is_empty() && !prompt.is_empty() {
                    opening.push(AgentMessage::user_text(prompt));
                }
            } else {
                // 无 inbox：`opening` 输入非空时替代 `prompt` 分支（C1），否则沿用单
                // prompt 语义。两者皆空表示本轮无新输入（续跑由 `resume` 显式表达、
                // 常驻由 [`AgentRuntime::drive`] 表达），不注入空用户消息。
                opening = if !input_opening.is_empty() {
                    input_opening
                } else if prompt.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentMessage::user_text(prompt)]
                };
            }
        }
        if opening.is_empty() && !resume {
            // 无新输入：不开轮，但已水合的上下文照常写回（宿主 history 不能因
            // 提前收口而丢失，压缩策略已在步骤 3.5 构造并缓存）。
            self.write_back_context(held);
            return Ok(AgentOutput {
                output: String::new(),
                structured: None,
                reason: crate::event::TurnReason::Completed,
                messages: Vec::new(),
                tool_count: 0,
                input_tokens: 0,
                output_tokens: 0,
                overflow_recovered: false,
            });
        }

        // 6. 运行（在局部 `held` 上执行，run 收口后写回实例持有上下文——供
        //    续跑/压缩/查询）。错误路径同样写回（`?` 提前返回会丢掉 take 出的
        //    上下文，导致后续 run 丢失历史）。续跑模式走 `run_agent_loop_continue`
        //    （由内核校验末条非 assistant、历史非空）。
        let mut run = match if resume {
            crate::run_agent_loop_continue(
                &mut held,
                &config,
                &cancel,
                Arc::clone(&resolved.llm),
                sink.clone(),
            )
            .await
        } else {
            run_agent_loop(
                opening,
                &mut held,
                &config,
                &cancel,
                Arc::clone(&resolved.llm),
                sink.clone(),
            )
            .await
        } {
            Ok(run) => run,
            Err(e) => {
                self.write_back_context(held);
                return Err(e.into());
            }
        };

        // 6.5 溢出自愈（对齐 dsh compaction-basic 的 request-error 恢复）：
        // 错误收尾命中 prompt_too_long 时解析真值窗口 → 窗口覆盖 → 弹出错误
        // assistant → 强制压缩 → 续跑重试（同一 sink，聚合 state 续计）。
        // 最多一次自愈：续跑仍溢出按原错误收尾返回。
        let mut overflow_recovered = false;
        if run.reason == crate::event::TurnReason::Error && self.overflow_retries > 0 {
            if let Some(state) = &self.compaction {
                let strategy =
                    state.strategy.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                if let Some(strategy) = strategy {
                    if let Some(AgentMessage::Assistant(last)) = held.messages.last().cloned() {
                        let mut text = String::new();
                        for block in &last.content {
                            if let ava_providers::ContentBlock::Text { text: piece } = block {
                                text.push_str(piece);
                            }
                        }
                        let overflow_limit =
                            if crate::compaction::is_prompt_too_long_error(&text) {
                                crate::compaction::parse_input_limit_from_error(
                                    &text,
                                    strategy.output_reserve(),
                                )
                            } else {
                                None
                            };
                        if let Some(limit) = overflow_limit {
                            strategy.set_window_override(limit);
                            if matches!(held.messages.last(), Some(AgentMessage::Assistant(_))) {
                                held.messages.pop();
                            }
                            let _ = strategy.compact_now(&held.messages).await;
                            if let Ok(continued) = crate::run_agent_loop_continue(
                                &mut held, &config, &cancel, Arc::clone(&resolved.llm), sink,
                            )
                            .await
                            {
                                run.messages.extend(continued.messages);
                                run.reason = continued.reason;
                                overflow_recovered = true;
                            }
                        }
                    }
                }
            }
        }
        self.write_back_context(held);

        // 6. 末次强制进度回调（保证最终进度送达）。
        emit_progress(&state, progress.as_ref(), None, true);

        // 7. 聚合输出。
        let snap = snapshot(&state);
        let structured =
            if structured_output { extract_structured_output(&snap.output) } else { None };
        Ok(AgentOutput {
            output: snap.output,
            structured,
            reason: run.reason,
            messages: run.messages,
            tool_count: snap.tool_count,
            input_tokens: snap.input_tokens,
            output_tokens: snap.output_tokens,
            overflow_recovered,
        })
    }

    /// 常驻驱动：装配同 [`AgentRuntime::run`]，但以常驻模式驱动——inbox 空时
    /// 不散场，挂起等待下一次投递（`followup`/`steer`/`inject`）自动续轮/续步，
    /// 直至 `cancel`。事件经 sink 流式下发；返回的 [`AgentOutput`] 携带本次常驻
    /// 段的聚合结果（`messages` = 本段新增消息，`reason` = 收口原因），宿主据此
    /// 判断是否需要自愈续跑。对齐 dsh `ReactLoopAgent` / `SessionService`：内核
    /// 处理 + 钩子，inbox 控制续轮/续步。
    ///
    /// 返回 `Err` 仅当装配（解析/工具面）失败或内核前置条件违约；运行期错误以
    /// 事件收尾呈现。
    #[tracing::instrument(name = "agent_runtime_drive", skip_all, fields(bare_model = %resolved_model_bare(&input)))]
    pub async fn drive(&self, input: AgentInput) -> Result<AgentOutput, AgentRunError> {
        let AgentInput {
            prompt,
            opening: input_opening,
            // 常驻路径的开轮由 inbox（`claim_open` / 唤醒）驱动，续跑模式不参与。
            resume: _,
            tools: input_tools,
            history,
            system_prompt,
            model,
            max_tokens,
            max_turns,
            config_overrides,
            structured_output: _,
            hooks,
            cancel,
            sinks,
            progress,
            resolved,
        } = input;

        // 1. 有效模型（同 run）。
        let resolved = match resolved {
            Some(r) => r,
            None => {
                let model = model.or_else(|| self.def.as_ref().and_then(|d| d.model.clone()));
                self.deps.provider.resolve(model.as_deref()).map_err(AgentRunError::Resolve)?
            }
        };

        // 2. 工具面（同 run：直传优先，否则端口装配）。
        let tools = resolve_tools(input_tools, &self.deps, self.def.as_ref(), &resolved).await?;

        // 3. 上下文 + 配置（同 run：短临界区 take，常驻收口后写回）。
        let mut held = {
            let mut guard = self
                .context
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = guard.get_or_insert_with(AgentContext::new);
            if !history.is_empty() {
                slot.messages = history;
            }
            slot.system_prompt =
                system_prompt.or_else(|| self.def.as_ref().map(|d| d.system_prompt.clone()));
            slot.tools = tools;
            std::mem::take(slot)
        };
        let mut config = LoopConfig::new(resolved.bare_model.clone(), hooks.convert_to_llm.clone());
        config.vision = resolved.vision;
        config.max_tokens = max_tokens
            .or_else(|| resolved.capabilities.as_ref().and_then(|c| c.context_window_output))
            .unwrap_or(config.max_tokens);
        config.max_tool_steps = max_turns;
        // 配置覆盖（C3，同 run）。
        if let Some(overrides) = config_overrides {
            overrides.apply(&mut config);
        }
        let hooks_inbox = hooks.inbox.clone();
        config.hooks = hooks;
        if hooks_inbox.is_none() {
            if let Some(stateful) = &self.inbox {
                config.hooks.inbox = Some(Arc::new(stateful.clone()) as Arc<dyn crate::inbox::Inbox>);
            }
        }

        // 3.5 压缩装配（同 run）。
        if let Some(state) = &self.compaction {
            let mut guard = state.strategy.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_none() {
                *guard = Some((state.factory)(CompactionInput {
                    resolved: &resolved,
                    config: &config,
                    cancel: &cancel,
                }));
            }
            if let Some(strategy) = guard.as_ref() {
                mount_compaction_context(&mut config, strategy.hook());
            }
            drop(guard);
        }

        // 4. 事件链（同 run）。
        let state = Arc::new(std::sync::Mutex::new(ProgressState::default()));
        let sink = sink_chain(sinks, Arc::clone(&state), progress.clone());

        // 5. 空闲唤醒开轮（同 run）。
        let mut opening: Vec<AgentMessage> = Vec::new();
        if let Some(stateful) = &self.inbox {
            if let Some(message) = stateful.claim_open() {
                opening.push(message);
            }
            let wakeup = stateful.take_wakeup();
            if opening.is_empty() && wakeup {
                opening.extend(stateful.drain_next_step());
            }
            if opening.is_empty() && !input_opening.is_empty() {
                opening = input_opening;
            } else if opening.is_empty() && !prompt.is_empty() {
                opening.push(AgentMessage::user_text(prompt));
            }
        } else {
            // 无 inbox：`opening` 输入非空时替代 `prompt` 分支（C1）；两者皆空
            // 表示本次常驻段无新输入（自愈续跑等），不注入空用户消息。
            opening = if !input_opening.is_empty() {
                input_opening
            } else if prompt.is_empty() {
                Vec::new()
            } else {
                vec![AgentMessage::user_text(prompt)]
            };
        }

        // 6. 常驻运行：inbox 空挂起等待，直至取消（driver 不散场）。
        let result = crate::run_agent_loop_resident(
            opening,
            &mut held,
            &config,
            &cancel,
            Arc::clone(&resolved.llm),
            sink,
        )
        .await;
        self.write_back_context(held);
        match result {
            Ok(run) => {
                emit_progress(&state, progress.as_ref(), None, true);
                let snap = snapshot(&state);
                Ok(AgentOutput {
                    output: snap.output,
                    structured: None,
                    reason: run.reason,
                    messages: run.messages,
                    tool_count: snap.tool_count,
                    input_tokens: snap.input_tokens,
                    output_tokens: snap.output_tokens,
                    overflow_recovered: false,
                })
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// 工具面装配（C2）：直传优先，否则经 [`ToolSource`] 端口装配；二者皆缺报错。
async fn resolve_tools(
    direct: Option<Vec<Arc<dyn AgentTool>>>,
    deps: &AgentDeps,
    def: Option<&AgentDefinition>,
    resolved: &ResolvedModel,
) -> Result<Vec<Arc<dyn AgentTool>>, AgentRunError> {
    if let Some(tools) = direct {
        return Ok(tools);
    }
    match &deps.tools {
        Some(source) => source.tools_for(def, resolved).await.map_err(AgentRunError::Tools),
        None => Err(AgentRunError::Tools(
            "no tool surface: neither AgentInput.tools nor AgentDeps.tools is set".into(),
        )),
    }
}

/// instrument 字段占位（解析产物直传时 bare_model 未知，记录占位值）。
fn resolved_model_bare(input: &AgentInput) -> String {
    input
        .resolved
        .as_ref()
        .map(|r| r.bare_model.clone())
        .or_else(|| input.model.clone())
        .unwrap_or_else(|| "default".into())
}

/// 把门面压缩策略挂到 `transform_context`：宿主已挂同名钩子时**组合**而非覆盖
/// （策略在内层先变换，宿主注入在外层继续），保留宿主的注入组合。
fn mount_compaction_context(config: &mut LoopConfig, policy: crate::hooks::TransformContext) {
    config.hooks.transform_context = Some(match config.hooks.transform_context.take() {
        Some(host) => crate::hooks::compose_transform_context(policy, host),
        None => policy,
    });
}

/// 基础 `convert_to_llm`（兼容别名）：统一口径见 [`crate::hooks::default_convert_to_llm`]。
pub fn basic_convert_to_llm() -> ConvertToLlm {
    default_convert_to_llm()
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
