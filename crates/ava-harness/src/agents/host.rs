//! 子 Agent 宿主端口 — 抽象「如何运行一个嵌套 Agent 循环」。
//!
//! `ava-agents` 不依赖业务层；通过 `SubAgentHost` 端口由业务层（ava-server）
//! 注入实现，从而避免循环依赖。

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// 子智能体权限策略。
///
/// 见 `docs/ava-server/modules/subagent/ava-subagent-permission-bridge-design.md`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubAgentPermission {
    /// 继承父级权限引擎与审批器（默认）：
    /// 子智能体的审批请求经父级审批通道（WS 审批卡片 / ACP）回填，并带来源徽标。
    #[default]
    Inherit,
    /// 受信隔离：全放行 + 拒绝审批（历史行为，需显式声明）。
    Trusted,
}

/// 子 Agent 运行选项。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubAgentOptions {
    /// 子 Agent 类型（general / explore / plan / custom）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// 子 Agent 系统提示词覆盖（若设置则优先于 agent_type 分派）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// 是否覆盖模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 最大输出 token。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// 最大轮数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// 是否要求结构化（JSON）输出。
    #[serde(default)]
    pub structured_output: bool,
    /// 隔离模式（预留：none / worktree）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// 复用同身份子代理的 sidechain 历史（含压缩边界）作为起始上下文。
    /// 身份 = agent_key > def.agent_type；无身份时本参数忽略（保持 fresh）。
    #[serde(default)]
    pub resume_history: bool,
    /// 显式身份键（跨 run 复用的命名空间；委派工具参数透传）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    /// 团队名（队友形态时设置）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    // ── 显式共享（默认 false = 全隔离）──
    /// 共享工具注册表。
    #[serde(default)]
    pub share_registry: bool,
    /// 随父级一起中止。
    #[serde(default)]
    pub share_abort: bool,
    /// 加入父级消息总线。
    #[serde(default)]
    pub share_mailbox: bool,
    /// 权限策略：默认继承父级权限引擎与审批器。
    #[serde(default)]
    pub permission: SubAgentPermission,
    /// 父级取消令牌：宿主据此 `child_token()` 级联中止子 run（会话停止时由工具层
    /// 随调用注入）；`None` 回退宿主级令牌（workflow/cli 等无父会话场景）。
    /// 运行时注入，非 JSON 契约字段。
    #[serde(skip)]
    pub cancel: Option<CancellationToken>,
}

/// 子 Agent 运行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubAgentResult {
    /// ok / dead（dead = 失败/跑偏）。
    pub kind: String,
    /// 子 Agent 唯一标识（sidechain transcript 的 session_id；用于主会话历史反查）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 输出文本。
    #[serde(default)]
    pub output: String,
    /// 结构化输出（若要求）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<Value>,
    /// 使用的模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// token 数。
    #[serde(default)]
    pub token_count: u32,
    /// 工具调用次数。
    #[serde(default)]
    pub tool_count: u32,
    /// 子 Agent 累计输入 token（用量回传，主会话预算统计纳入）。
    #[serde(default)]
    pub input_tokens: u32,
    /// 子 Agent 累计输出 token（用量回传）。
    #[serde(default)]
    pub output_tokens: u32,
    /// 子 Agent 累计花费（USD，用量回传）。
    #[serde(default)]
    pub cost_usd: f64,
    /// 若以 `isolation: "worktree"` 运行且保留了有变更的 worktree，返回其路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

/// 子 Agent 实时进度。
///
/// 子 Agent 执行期间由宿主多次回调，业务层据此转发为前端可渲染的实时进度。
#[derive(Debug, Clone, Serialize)]
pub struct SubAgentProgress {
    /// 子 Agent 唯一标识（task 一个；swarm 每个子任务一个）。
    pub agent_id: String,
    /// 子 Agent 类型（general-purpose / explore / worker / swarm…）。
    pub agent_type: String,
    /// 思考增量（累计完整思考文本）。
    pub thought: String,
    /// thinking 尾段快照（thinking 模型的推理文本，仅保留最新动向；
    /// `None` = 无 thinking。live 前端据此在分支叙述行展示思考摘要）。
    pub thought_thinking: Option<String>,
    /// 最近一次调用的工具名。
    pub last_tool: Option<String>,
    /// 最近一次调用的工具入参（子引擎 `ToolStarted.args` 原样透传，
    /// 前端过程行据此展示完整宾语并可展开详情）。
    pub last_tool_args: Option<Value>,
    /// 最近一次工具的结束状态（子引擎 `ToolFinished.status`，finish 瞬间携带）。
    pub last_tool_status: Option<String>,
    /// 最近一次工具的结果（子引擎 `ToolFinished.result`，finish 瞬间携带，
    /// 前端过程行据此回填详情，与主干 tool_finished 同源）。
    pub last_tool_result: Option<String>,
    /// 已调用工具次数。
    pub tool_count: u32,
    /// 已消耗 token（input+output 累计；轮末与工具边界随进度回调刷新）。
    pub tokens: u32,
}

/// 子 Agent 实时进度回调。
pub type SubAgentProgressFn = Box<dyn Fn(SubAgentProgress) + Send + Sync>;

/// 子 Agent 宿主端口。
pub trait SubAgentHost: Send + Sync {
    /// 运行一个子 Agent，返回结果。
    ///
    /// `on_progress`：可选的实时进度回调，子 Agent 执行期间多次调用；
    /// 传 `None` 表示不收集进度（行为与旧签名一致）。
    ///
    /// 返回 `Box<dyn Future>` 以兼容 `dyn SubAgentHost` trait 对象用法
    /// （RPITIT 不兼容 dyn），调用方对其 `.await` 即可。
    fn run<'a>(
        &'a self,
        prompt: &'a str,
        opts: SubAgentOptions,
        on_progress: Option<SubAgentProgressFn>,
    ) -> Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>>;

    /// 便捷方法：运行子 Agent 但不收集实时进度。
    fn run_simple<'a>(
        &'a self,
        prompt: &'a str,
        opts: SubAgentOptions,
    ) -> Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(self.run(prompt, opts, None))
    }
}

/// 从文本提取结构化输出。
///
/// 优先级：
/// 1. ```json ... ``` 或 ``` ... ``` 代码块
/// 2. 自然文本中首个可解析的平衡 `{}` 对
///
/// 仅返回纯对象（非数组/数字/字符串）。
pub fn extract_structured_output(text: &str) -> Option<Value> {
    // 1. 代码块。
    for marker in ["```json", "```json\n", "```"] {
        if let Some(start) = text.find(marker) {
            let after = &text[start + marker.len()..];
            if let Some(end) = after.find("```") {
                let candidate = after[..end].trim();
                if let Ok(value) = serde_json::from_str::<Value>(candidate) {
                    if value.is_object() {
                        return Some(value);
                    }
                }
            }
        }
    }
    // 2. 平衡 {} 对（字符串感知：引号内的 `{`/`}` 不计深度，`\"` 不结束字符串）。
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut depth = 0i32;
            let mut in_string = false;
            let mut escaped = false;
            let mut j = i;
            while j < bytes.len() {
                let b = bytes[j];
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_string = false;
                    }
                } else {
                    match b {
                        b'"' => in_string = true,
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                let candidate = &text[i..=j];
                                if let Ok(value) = serde_json::from_str::<Value>(candidate) {
                                    if value.is_object() {
                                        return Some(value);
                                    }
                                }
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                j += 1;
            }
        }
        i += 1;
    }
    tracing::warn!(
        target: "ava_agents::structured_output",
        "structured output extraction failed (len={}): {}",
        text.len(),
        text.chars().take(200).collect::<String>()
    );
    None
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;