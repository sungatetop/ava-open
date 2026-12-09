//! WelcomeAgent：装配工具面与提示词，驱动一次「查上下文 → 校验落盘」的 agent 循环。
//!
//! 不走完整 `assemble`（无需工具注册表/权限/钩子/压缩），与记忆流水线的
//! fork-agent 同一骨架：`provider::resolve` + `llm_stream` + `run_agent_loop`。
//! 成功判据为 [`WelcomeGenerateTool`] 在本轮内写入共享槽位（而非模型文本）。

use std::sync::{Arc, Mutex, PoisonError};

use ava_harness::message::AgentMessage;
use ava_harness::stream::LlmStream;
use ava_harness::tool::AgentTool;
use ava_harness::transcript::UserPartition;
use ava_harness::{run_agent_loop, AgentContext, LoopConfig};
use tokio_util::sync::CancellationToken;

use crate::assembly::provider;
use crate::providers::router::ProviderRouter;
use crate::session_query::{SessionQueryScope, SessionRead, SessionSearch};
use crate::welcome::tools::{WelcomeGenerateTool, WelcomeQueryTool};
use crate::welcome::{WelcomeContext, WelcomeData, WelcomeStore};

/// 工具步上限：正常两跳（`welcome_query` → `welcome_generate`），余量留给
/// 会话细节查询与「被工具拒绝后修正重写」。
const MAX_TOOL_STEPS: u32 = 6;

/// 欢迎页生成 agent。
pub struct WelcomeAgent {
    store: WelcomeStore,
    router: Arc<Mutex<ProviderRouter>>,
    default_model: String,
    /// 生成目标分区：由请求侧捕获并显式传入，后台任务不读全局座位槽位，
    /// 避免生成期间用户切号导致产物落进他人分区（跨账号污染）。
    partition: UserPartition,
}

impl WelcomeAgent {
    pub fn new(
        store: WelcomeStore,
        router: Arc<Mutex<ProviderRouter>>,
        default_model: String,
        partition: UserPartition,
    ) -> Self {
        Self {
            store,
            router,
            default_model,
            partition,
        }
    }

    /// 执行一次生成：解析默认模型 → 驱动工具循环 → 取本轮写入快照。
    pub async fn run(&self, ctx: WelcomeContext) -> Result<WelcomeData, String> {
        let partition_key =
            crate::providers::router::ProviderRouter::partition_key(&self.partition);
        let resolved = provider::resolve(&self.router, Some(&partition_key), &self.default_model, None)?;
        let llm = provider::llm_stream(&resolved);
        self.run_with(ctx, resolved.bare_model, llm).await
    }

    /// 循环执行段（`llm` 为测试注入缝，同 `memory_pipeline` 的 fork-agent 写法）。
    async fn run_with(
        &self,
        ctx: WelcomeContext,
        model: String,
        llm: Arc<dyn LlmStream>,
    ) -> Result<WelcomeData, String> {
        let written: Arc<Mutex<Option<WelcomeData>>> = Arc::new(Mutex::new(None));
        let mut context = AgentContext {
            system_prompt: Some(WELCOME_AGENT_SYSTEM.to_string()),
            messages: Vec::new(),
            tools: self.build_tools(&ctx, Arc::clone(&written)),
        };
        let mut config = LoopConfig::new(model, crate::assembly::basic_convert_to_llm());
        config.max_tool_steps = Some(MAX_TOOL_STEPS);
        let cancel = CancellationToken::new();
        let sink: ava_harness::EventSink = Arc::new(|_| {});
        let prompts = vec![AgentMessage::user_text(build_task_prompt(&ctx))];

        run_agent_loop(prompts, &mut context, &config, &cancel, llm, sink)
            .await
            .map_err(|e| format!("welcome agent 运行失败: {e}"))?;

        let saved = written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        saved.ok_or_else(|| "welcome agent 未调用 welcome_generate".to_string())
    }

    /// 工具面：`welcome_query` + `welcome_generate`，白名单非空时再挂
    /// `session_search` / `session_read`（作用域 = 同一份白名单）。
    fn build_tools(
        &self,
        ctx: &WelcomeContext,
        written: Arc<Mutex<Option<WelcomeData>>>,
    ) -> Vec<Arc<dyn AgentTool>> {
        let mut tools: Vec<Arc<dyn AgentTool>> = vec![
            Arc::new(WelcomeQueryTool::new(
                self.store.clone(),
                ctx.clone(),
                self.partition.clone(),
            )),
            Arc::new(WelcomeGenerateTool::new(
                self.store.clone(),
                ctx.clone(),
                written,
                self.partition.clone(),
            )),
        ];
        let allowed: Vec<std::path::PathBuf> = ctx
            .allowed_workspaces
            .iter()
            .map(std::path::PathBuf::from)
            .collect();
        if let Some(default_workspace) = allowed.first() {
            let partition = self.partition.clone();
            tools.push(Arc::new(
                SessionSearch::new(partition.clone(), default_workspace.clone(), String::new())
                    .with_scope(SessionQueryScope::Allowed(allowed.clone())),
            ));
            tools.push(Arc::new(
                SessionRead::new(partition, default_workspace.clone())
                    .with_scope(SessionQueryScope::Allowed(allowed)),
            ));
        }
        tools
    }
}

/// 生成流程与约束（输出格式由工具 `input_schema` 承担，不再规定 JSON 文本）。
const WELCOME_AGENT_SYSTEM: &str = r#"你是 Ava 欢迎页的内容生成 agent。用户打开空会话时，欢迎页展示一条 greeting 与 4 张快捷操作卡片。

# 流程（必须遵守）
1. 先调用 `welcome_query` 获取：当前缓存、白名单工作空间、最近会话、近期已生成过的 greeting。
2. 需要更具体的会话细节时，用 `session_search`（必要时 `session_read`）补充上下文；这类调用最多 2 次，不要反复检索。
3. 必须调用一次 `welcome_generate` 落盘。被工具拒绝（返回错误）时，按错误提示修正后再次调用，最多重试 2 次。
4. 不要向用户输出任何解释性文字。

# 内容要求
- greeting：不超过 30 字的中文问候语，结合用户最近的工作内容与节奏，避免空洞的"祝您工作愉快"；不得与近期已生成过的 greeting 重复。
- 恰好 4 张卡片，覆盖四种类型：继续工作、新任务、回顾总结、探索学习，避免同质化。
- 至少 2 张卡片与最近会话的主题相关。
- title 不超过 15 字；prompt 是用户点击后直接发送的指令，必须完整、可独立执行（例如"请审查 src/agent.rs 并给出优化建议"，而不是"代码审查"）。
- workspace_path 只能原样取自 `welcome_query` 返回的 allowed_workspaces；卡片与那个工作空间无关、或属于通用引导时省略该字段（禁止编造路径）。
- 会话列表为空（新用户）时：greeting 表示欢迎，卡片为入门引导（了解 Ava 能力、创建第一个项目、保存第一条记忆、生成创作画布）。"#;

/// 本轮任务提示词：只放动态上下文（会话/记忆/指纹）。
fn build_task_prompt(ctx: &WelcomeContext) -> String {
    format!(
        "## 最近的会话\n{}\n\n## 用户记忆\n{}\n\n## 本轮会话指纹\n{}\n\n请按流程先调用 welcome_query，再用 welcome_generate 落盘。",
        ctx.sessions_brief, ctx.memory_brief, ctx.fingerprint
    )
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
