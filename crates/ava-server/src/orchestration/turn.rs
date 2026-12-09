//! 编排节点回合请求契约（自 `sessions.rs` 类型区归位到编排域）。
//!
//! [`OrchestrationTurnRequest`] 是编排执行器向会话层发起单轮 LLM 回合的请求
//! 契约（Agent / 语义路由 / Loop 判定共用）；[`ToolCallTrace`] 为回合内工具
//! 调用轨迹的传输单元；[`OrchestrationTurnHost`] 为编排驱动节点回合的宿主端口
//! （由会话层实现，编排服务经 trait 对象调用）。

use serde_json::Value;

use crate::sessions::{AttachmentInput, SessionInfo};

use std::future::Future;
use std::pin::Pin;

/// 编排节点回合返回值：`(最终文本, 用量快照, 结构化输出 payload)`。
pub type OrchestrationTurnOutput = (String, crate::session_run::UsageSnapshot, Option<Value>);

/// 编排回合宿主端口（对齐 `ava_harness::agents::SubAgentHost` 先例）。
///
/// 编排服务经此 trait 对象驱动节点回合与节点会话生命周期，不依赖会话层
/// 具体类型；由 [`crate::sessions::SessionService`] 实现（会话装配能力
/// 强绑定其私有状态，实现留在会话域）。
///
/// 返回 `Pin<Box<dyn Future>>` 以兼容 `dyn` trait 对象用法（RPITIT 不兼容
/// dyn），调用方对其 `.await` 即可。
pub trait OrchestrationTurnHost: Send + Sync {
    /// 编排节点专用：在会话上执行一轮并等待完成，返回 `(最终文本, 用量, 结构化输出 payload)`。
    ///
    /// payload 仅在 `output_tool=Some` 且回合内模型调用过 [`OUTPUT_TOOL_NAME`]
    /// 时非空（取最后一次调用的参数对象）。
    fn run_for_orchestration<'a>(
        &'a self,
        id: &'a str,
        req: OrchestrationTurnRequest,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<OrchestrationTurnOutput, String>> + Send + 'a>>;

    /// 创建节点聊天会话（编排节点会话装配，`session_type="orchestration"`）。
    fn create_session<'a>(
        &'a self,
        workspace_path: Option<&'a str>,
        session_type: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SessionInfo, String>> + Send + 'a>>;

    /// 删除会话（编排清空节点会话时清理底层会话数据与 transcript）。
    /// 返回是否发生删除。
    fn delete_session<'a>(
        &'a self,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>>;
}

/// 编排节点回合内的工具调用轨迹（journal 挂点传输单元，service 侧落盘 journal）。
#[derive(Debug, Clone)]
pub struct ToolCallTrace {
    /// 工具名。
    pub tool: String,
    /// started / finished。
    pub phase: &'static str,
    /// 结束状态（finished 时有值）。
    pub status: Option<String>,
    /// 事件时间（RFC3339）。
    pub ts: String,
}

/// 编排节点单轮 LLM 回合请求（Agent / 语义路由 / Loop 判定共用）。
#[derive(Debug, Default, Clone)]
pub struct OrchestrationTurnRequest {
    /// 用户输入（节点提示词）。
    pub text: String,
    /// 运行时覆盖模型（`provider:model` 或裸模型名，与 `send` 解析语义一致）。
    pub model: Option<String>,
    /// agent 系统提示词注入（语义路由/Loop 判定的指令、Agent 节点的广场智能体提示词）。
    pub agent_prompt: Option<String>,
    /// 采样温度覆盖。
    pub temperature: Option<f32>,
    /// 最大输出 token 覆盖。
    pub max_tokens: Option<u32>,
    /// 工具面控制：`None` = 默认面（全量减 [`ORCHESTRATION_BLOCKED_TOOLS`] 高危工具）；
    /// `Some(list)` = 仅白名单内工具（空列表 = 全禁，语义路由/Loop 判定使用）。
    pub tool_allowlist: Option<Vec<String>>,
    /// MCP server 白名单（Agent 节点级收敛）：`None` = 不限制（默认全部已连
    /// server）；`Some(list)` = 在默认面基础上仅保留列出 server 的 MCP 工具。
    pub mcp_servers: Option<Vec<String>>,
    /// 节点挂载技能（Agent 节点级）：以提示词注记声明可用技能面（经 `Skill`
    /// 工具调用，ava 渐进式披露语义；`Skill` 在工具面内才可实际调用）。
    pub skills: Option<Vec<String>>,
    /// 工具调用轨迹回流通道（journal 挂点；None = 不采集）。
    pub tool_events: Option<tokio::sync::mpsc::UnboundedSender<ToolCallTrace>>,
    /// 模型流式文本增量回流通道（Agent 节点流式预览/journal 挂点；None = 不采集）。
    pub delta_events: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    /// 多模态输入图像（Start 节点 image 变量系统级收集，对齐 Dify `sys.files`）；
    /// 经 `build_user_input` 映射为 `InputContentBlock::Image` 进入引擎回合。
    pub images: Vec<AttachmentInput>,
    /// 结构化输出工具参数 schema（Agent 节点声明输出非空时）：注册表追加合成
    /// 工具 [`OUTPUT_TOOL_NAME`]（参数 schema 即该值），模型经工具调用提交最终
    /// 结构化输出；回合内该工具的调用参数作为结构化 payload 捕获（对齐 Dify
    /// agent_v2 工具化输出路径）。`None` = 无输出工具。
    pub output_tool: Option<Value>,
}

/// Agent 节点结构化输出的合成工具名（PascalCase 对齐工具命名约定）。
/// Agent 节点结构化输出的合成工具名（M10d-2 起权威定义在 `session_run`，
/// 此处 re-export 供编排域消费——`session_run::apply_tool_face` 以同名常量注册
/// 合成工具，`turn_host` 捕获其调用参数）。
pub use crate::session_run::OUTPUT_TOOL_NAME;

/// 编排节点默认阻断的高危工具：编排域内递归（子智能体调度/专家委派/工作流或
/// 编排拉起）与域外状态（goal）。详见 docs/ava-server/modules/orchestration/orchestration-optimization-plan.md §5.2。
pub const ORCHESTRATION_BLOCKED_TOOLS: &[&str] = &[
    "SpawnAgent",
    "Worker",
    "TaskStatus",
    "DelegateToExpert",
    "CreateExpertAgent",
    "WorkflowRun",
    "WorkflowSave",
    "OrchestrationRun",
    "GetGoal",
    "UpdateGoal",
];
