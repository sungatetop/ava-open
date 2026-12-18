//! 子代理装配：复用主装配基建（provider 解析 / 工具收集），差异仅在工具面与
//! 系统提示词（设计 §4.1 步骤 3）。
//!
//! S1 演进（`docs/ava-harness/design/agent-facade-evolution-plan.md`）：子 run
//! 改经 `AgentRuntime` 门面执行，本模块收敛为门面的两个装配件——
//! - **工具面端口** [`SubagentToolSource`]：构造期完成注册表构建（内置 + 共享 +
//!   视觉门控，**排除 MCP**——会话级连接不进子上下文）与 `AgentDef.allows`
//!   白名单门控（翻译为 `resolve_active`，与主装配同一条激活路径；编排/专家
//!   工具本就不在基础面内——M9b 接入主装配时也只挂主装配，结构上防递归越权），
//!   `tools_for` 返回既收口面（门控已在构造期完成，def 参数不重复消费）；
//! - **系统提示词** [`subagent_system_prompt`]：`opts.system_prompt` 直传优先，
//!   否则 catalog 分派定义的 `system_prompt`；其后拼接最小 environment 分节
//!   （cwd / git 与否 / 平台 / 模型，不带 git 快照与主提示词其余分节，保持
//!   sidechain 隔离语义）与末轮「汇报要求」收尾约束；
//! - **隔离历史**：子 run 从空历史开始（sidechain 上下文边界），不读主会话
//!   transcript；`session_id` 传子代理 id 仅供 todo 落盘按子代理隔离。

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use ava_harness::agent_runtime::{ResolvedModel, ToolSource, ToolSourceFuture};
use ava_harness::agents::{AgentDefinition, SubAgentOptions};
use ava_harness::tool::AgentTool;

use crate::assembly::{self, AssemblyDeps, AssemblyInput, ResolvedProvider};

/// 子代理工具面端口（门面 `ToolSource` 实现）：构造期建注册表并完成 def 门控，
/// 工具面只建一次；`tools_for` 返回持有面的克隆。
pub struct SubagentToolSource {
    tools: Vec<Arc<dyn AgentTool>>,
}

impl SubagentToolSource {
    /// 异步构造：`build_subagent_registry`（内置 + 共享 + 视觉门控，排除 MCP）
    /// → `AgentDef.allows` 白名单门控 → `resolve_active` 收口面。
    ///
    /// `model`：有效模型（`provider:model` 全名，工具装配消费）；`resolved`：
    /// 宿主预解析产物（视觉门控来源）；`def`：catalog 分派产物（`None` = 不
    /// 约束）；`exec_mode_source`：沙箱执行模式动态源（父会话档位联动，
    /// `Full` 档直通；`None` = 仅用静态设置）。
    pub async fn build(
        deps: &AssemblyDeps,
        workspace_path: &Path,
        agent_id: &str,
        model: &str,
        def: Option<&AgentDefinition>,
        resolved: &ResolvedProvider,
        exec_mode_source: Option<Arc<dyn ava_toolkit::ExecModeSource>>,
    ) -> Result<Self, String> {
        let workspace_path = ava_harness::transcript::canonical_workspace_root(workspace_path);
        // 注册表构建入参：todo 落盘按子代理 id 隔离；子代理面本期维持全量直出
        // （设计 §1.2 非目标；P3 评估放行元工具）。
        let input = AssemblyInput {
            workspace_path,
            session_id: Some(agent_id.to_string()),
            model: Some(model.to_string()),
            reasoning_effort: None,
            agent_prompt: None,
            subagent: None,
            steering: None,
            scope: crate::assembly::AssemblyScope::Session,
            todo_store_path: None,
            todo_event_sink: None,
            // 子代理恒 NonHuman：不注入 turn 探针 → goal 工具 fail-closed（方案 §4.4）。
            turn_probe: None,
            active_tools: None,
            allowed_tools: None,
            excluded_tools: HashSet::new(),
            tool_search_mode: assembly::ToolSearchMode::Off,
            exec_mode_source,
            shell_escalator: None,
        };
        let registry = Arc::new(
            assembly::tools::build_subagent_registry(
                &assembly::tools::ToolDeps {
                    default_model: &deps.default_model,
                    data_dir: &deps.data_dir,
                    partition: deps.partition.as_ref(),
                    mcp: &deps.mcp,
                    plugins: &deps.plugins,
                    extra_tools: &deps.extra_tools,
                    creative: &deps.creative,
                    workflow: &deps.workflow,
                    orchestration: &deps.orchestration,
                    // comfy 双工具 P3a 起放行子代理面（设计 §6.3 P3 决策：主面/子代理
                    // 均注册且免审批；enabled 门控在装配与工具内双保险）。
                    comfy: &deps.comfy,
                    // speak 工具放行子代理面（设计 §3.3：主面/子代理同条件注册）。
                    tts: &deps.tts,
                },
                &input,
                resolved,
            )
            .await,
        );
        // 门控统一（G6）：`AgentDef.allows` 翻译为白名单，走与主装配同一条
        // `resolve_active` 路径（仅注册表内名字生效，未知名自然忽略）。
        let allowed: Option<HashSet<String>> = def.map(|d| {
            registry
                .names()
                .into_iter()
                .filter(|n| d.allows(n))
                .collect()
        });
        let tools = registry.resolve_active(None, allowed.as_ref(), &input.excluded_tools);
        Ok(Self { tools })
    }

    /// 收口后的工具面（压缩管线 overhead 估算消费）。
    pub fn tools(&self) -> &[Arc<dyn AgentTool>] {
        &self.tools
    }
}

impl ToolSource for SubagentToolSource {
    fn tools_for<'a>(
        &'a self,
        _def: Option<&'a AgentDefinition>,
        _resolved: &'a ResolvedModel,
    ) -> ToolSourceFuture<'a> {
        // 门控已在构造期完成（build 持 def 收口），此处直接返回既定面。
        Box::pin(std::future::ready(Ok(self.tools.clone())))
    }
}

/// 子代理系统提示词：`opts.system_prompt` 直传优先，否则 catalog 分派定义的
/// `system_prompt`；其后拼接最小 environment 分节（cwd / 平台 / 模型）。
///
/// 末轮「汇报要求」约束：thinking 模型最终轮正文常为空白（推理在 thinking 里），
/// 若不强制文字收尾，宿主只能拿到最后一条历史正文甚至空串（`output` 语义
/// 「尽力而为」的边界）；此约束把最终汇报锚定到末轮正文。
pub fn subagent_system_prompt(
    opts: &SubAgentOptions,
    def: Option<&AgentDefinition>,
    workspace_path: &Path,
    model: &str,
) -> Result<String, String> {
    let workspace_path = ava_harness::transcript::canonical_workspace_root(workspace_path);
    let environment =
        ava_harness::tools::minimal_environment_section(&workspace_path.to_string_lossy(), model)
            .map_err(|e| e.to_string())?;
    let base = opts
        .system_prompt
        .clone()
        .or_else(|| def.map(|d| d.system_prompt.clone()))
        .unwrap_or_default();
    let prompt = if base.is_empty() {
        environment
    } else {
        format!("{base}\n\n{environment}")
    };
    Ok(format!(
        "{prompt}\n\n## 汇报要求\n任务结束（不再调用工具）时，最后一条消息必须用文字完整总结你的产出与结论；不要以空正文或仅thinking结束。"
    ))
}
