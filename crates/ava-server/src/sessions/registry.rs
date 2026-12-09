//! 会话装配域：工具注册表构建、权限组件、审批器选择、钩子执行器与项目规则匹配。
//!
//! 方法经 `impl SessionService`（跨文件 impl 块）挂载，直接访问 `SessionService`
//! 私有字段（同 crate 后代模块可见）；`PluginHookMcpExecutor` 与
//! `agent_frontmatter_hooks` 仅被本域 [`SessionService::build_hook_runner`] 使用。

use super::*;

impl SessionService {
    /// 按会话类型推导注册表作用域：群聊唤起会话用 GroupChat，其余（chat/task/渠道）用 Session。
    pub(super) fn scope_for_session_type(session_type: &str) -> RegistryScope {
        if session_type == "group_chat" {
            RegistryScope::GroupChat
        } else {
            RegistryScope::Session
        }
    }

    /// 构造会话钩子执行器（M10c harness 形态，返回具体 [`ava_harness::hooks::HookRunner`]）。
    ///
    /// - 配置来源：`<partition>/projects/<project-dir>/settings.json` 的 `hooks`
    ///   字段（与 CLI `SavedSettings` 同一路径约定，见项目数据目录规范），叠加
    ///   用户级 `<partition>/settings.json` 与项目级 `.claude/settings.json`，再依次合并
    ///   已启用插件的 `hooks/hooks.json`、工作区智能体 frontmatter hooks
    ///   （`.ava/agents`）与已启用技能 frontmatter hooks（对齐 claude-code 跨来源
    ///   累加、同 handler 去重）；
    /// - trust 门控：共享 `WorkspaceTrustStore` 判定工作区，未受信任 → `None`
    ///   （任何事件都不触发）；
    /// - 会话上下文：session_id / transcript_path（`<project-dir>/<id>.jsonl`）/
    ///   cwd / permission_mode 按会话注入；
    /// - MCP 执行器：注入 [`PluginHookMcpExecutor`]，使插件 `mcp_tool` 钩子可路由到
    ///   插件自带 MCP server（复用会话 MCP 连接池）。
    ///
    /// 返回 `None`：工作区未受信任，或未配置任何钩子（零开销跳过）。
    pub(super) fn build_hook_runner(
        &self,
        partition: &ava_harness::transcript::UserPartition,
        ws: &Path,
        session_id: &str,
        permission_mode: Option<String>,
    ) -> Option<Arc<ava_harness::hooks::HookRunner>> {
        let trusted = self
            .trust
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_trusted(ws);
        if !trusted {
            return None;
        }
        let project_dir = ava_harness::transcript::project_dir_for(ws);
        let settings_path = partition
            .projects()
            .join(&project_dir)
            .join("settings.json");
        // 对齐 claude-code 多来源：用户级 <分区根>/settings.json + 项目级 .claude/settings.json
        // + 工作区 settings.json，跨来源合并（同 handler 去重）。
        let user_settings = partition.root().join("settings.json");
        let project_settings = ws.join(".claude").join("settings.json");
        let settings_config = ava_harness::hooks::HookRunner::load_merged_from_files(
            &[&user_settings, &project_settings, &settings_path],
            ws,
        )
        .config_snapshot()
        .clone();
        // 再合并已启用插件的 claude-code 风格 `hooks/hooks.json` 通用 hooks，
        // 以及智能体 / 技能 frontmatter hooks（解析层定义可用即生效，语义同插件）。
        let plugin_config = self.plugins.enabled_hooks_config();
        let agent_config = agent_frontmatter_hooks(ws);
        let skill_config = self.skill_hooks.as_ref().map(|f| f()).unwrap_or_default();
        let merged = ava_harness::hooks::merge_configs([
            settings_config,
            plugin_config,
            agent_config,
            skill_config,
        ]);
        let runner = ava_harness::hooks::HookRunner::new(merged, ws)
            .with_session_ctx(ava_harness::hooks::HookSessionContext {
                session_id: session_id.to_string(),
                transcript_path: partition
                    .projects()
                    .join(&project_dir)
                    .join(format!("{session_id}.jsonl"))
                    .to_string_lossy()
                    .into_owned(),
                cwd: ws.to_string_lossy().into_owned(),
                permission_mode,
                agent_id: None,
                agent_type: None,
                trusted: true,
            })
            .with_mcp_executor(Arc::new(PluginHookMcpExecutor {
                mcp: self.mcp.conns(),
                plugins: Arc::clone(&self.plugins),
            }));
        (!runner.is_empty()).then(|| Arc::new(runner))
    }

    /// skill-learning 会话观察者（开关开启时按分区 + 工作区构造；`None` = 关闭零开销）。
    /// 仅主会话注入；子代理与团队成员引擎不注入（对齐 claude-code 排除子线程）。
    pub(super) fn skill_observer(
        &self,
        partition: &UserPartition,
        workspace: &Path,
    ) -> Option<Arc<dyn SessionObserver>> {
        self.skill_learning
            .as_ref()
            .and_then(|sl| sl.for_workspace_in(partition, workspace))
            .map(|observer| observer as Arc<dyn SessionObserver>)
    }

    /// skill search 主动发现器（每会话新建，去重状态会话隔离；`None` = 关闭
    /// 零开销）。与 skill-learning 同走主会话装配路径（handle_assembly），
    /// 子代理与团队成员引擎不经过该装配点。
    pub(super) fn skill_discovery(&self) -> Option<Arc<crate::skill_search::SkillDiscovery>> {
        self.skill_search
            .as_ref()
            .and_then(crate::skill_search::SkillSearchSettings::for_session)
    }
}

/// 插件 `mcp_tool` 钩子的 MCP 执行器（对齐 Codex `HookMcpExecutor`）。
///
/// 由 [`SessionService::hook_runner_for`] 注入到 `HookRunner`，将插件 `hooks/hooks.json`
/// 中声明的 `mcp_tool` 钩子路由到插件自带 MCP server（复用会话 MCP 连接池，stdio
/// server 复用连接）。server 名可为插件 `mcp.json` 的逻辑名或运行时命名。
struct PluginHookMcpExecutor {
    /// 会话 MCP 连接池（与工具装配同一 `MCPManager`）。
    mcp: Arc<ava_harness::mcp::MCPManager>,
    /// 插件管理器：解析插件 MCP server def（含用户策略门控）。
    plugins: Arc<crate::plugins::PluginManager>,
}

impl ava_harness::hooks::HookMcpExecutor for PluginHookMcpExecutor {
    fn call(
        &self,
        server: &str,
        tool: &str,
        input: serde_json::Value,
        _timeout_secs: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>
    {
        let mcp = Arc::clone(&self.mcp);
        let plugins = Arc::clone(&self.plugins);
        let server = server.to_string();
        let tool = tool.to_string();
        Box::pin(async move {
            // 从已启用插件 MCP server 解析 def（逻辑名或运行时命名；含用户策略门控）。
            let def = plugins.enabled_plugin_mcp_def_for(&server).ok_or_else(|| {
                format!("mcp_tool hook: unknown or disabled plugin mcp server '{server}'")
            })?;
            let result = mcp.call(&def, &tool, input).await?;
            Ok(ava_harness::mcp::extract_tool_result_text(&result))
        })
    }
}

/// 聚合工作区智能体 frontmatter hooks（`.ava/agents` 下的 `*.md` / `*.json` 定义，
/// 与 CLI 主线程 Agent 同一目录约定）。
///
/// 运行时语义与插件 hooks 一致：定义可用即生效（不做"仅该智能体运行时"作用域）。
pub(super) fn agent_frontmatter_hooks(ws: &Path) -> ava_harness::hooks::HooksConfig {
    let agents_dir = ws.join(".ava").join("agents");
    let (agents_md, _) = ava_harness::agents::load_agents_from_dir(
        &agents_dir,
        ava_harness::agents::AgentSource::Project,
    );
    let (agents_json, _) = ava_harness::agents::load_agents_from_json(
        &agents_dir,
        ava_harness::agents::AgentSource::Project,
    );
    ava_harness::hooks::merge_configs(agents_md.into_iter().chain(agents_json).map(|d| d.hooks))
}
