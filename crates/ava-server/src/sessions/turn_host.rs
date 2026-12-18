//! 编排回合执行环境（自 `sessions.rs` 拆出的 `turn_host` 子模块）。
//!
//! 承载 [`SessionService`] 对 [`OrchestrationTurnHost`] 端口的实现：编排节点
//! 回合驱动（受控工具面 / 运行时覆盖 / 结构化输出捕获）。M10d-2 起经 run_host
//! 路径执行——订阅会话广播 → `SessionRunHost::start_run` → 消费 `SessionEvent`
//! 至终态。

use std::future::Future;
use std::pin::Pin;

use super::*;
use crate::orchestration::turn::{
    OrchestrationTurnHost, OrchestrationTurnOutput, OrchestrationTurnRequest, ToolCallTrace,
    ORCHESTRATION_BLOCKED_TOOLS, OUTPUT_TOOL_NAME,
};
use crate::session_run::{RunInput, StartOutcome, UsageSnapshot};
use tokio_util::sync::CancellationToken;

impl SessionService {
    /// 编排节点专用：在会话上执行一轮并等待完成，返回最终答案与 token 用量。
    ///
    /// 与 `run_and_wait` 的差异：
    /// - 支持运行时模型/温度/最大输出覆盖（模型覆盖为 `provider:` 前缀三级解析）。
    /// - 支持 agent 系统提示词注入（Agent 节点绑定广场智能体时编译其提示词）。
    /// - 受控工具面：白名单 / 默认面减编排域高危工具（[`ORCHESTRATION_BLOCKED_TOOLS`]）
    ///   / MCP server 收敛 / 合成输出工具，经 `RunInput` 在 `start_run` 装配期生效。
    /// - `cancel` 令牌取消：经 `run_host.cancel_run` 协作中断进行中的 run。
    /// - 消费 `TurnEnd` 的 `UsageSnapshot`，供编排图聚合整图 token 用量。
    /// - 返回 `(最终文本, 用量, 结构化输出 payload)`：payload 仅在
    ///   `output_tool=Some` 且回合内模型调用过 [`OUTPUT_TOOL_NAME`] 时非空
    ///   （取最后一次调用的参数对象）。
    pub async fn run_for_orchestration(
        &self,
        id: &str,
        req: OrchestrationTurnRequest,
        cancel: &CancellationToken,
    ) -> Result<(String, UsageSnapshot, Option<Value>), String> {
        // 订阅先于启动：broadcast 缓冲保证启动与消费之间的事件不丢
        // （subscribe 内部经 get_or_load_handle 确保节点会话已装配）。
        // 程序化路径（编排节点无请求身份上下文）：座位分区解析（显式化）。
        let mut rx = self
            .subscribe(&self.partition_for_current(), id)
            .await?;
        let host = self
            .runtime
            .run_host
            .get()
            .ok_or_else(|| "run host 未装配".to_string())?
            .clone();

        // 系统提示词注入：agent 绑定提示词 + 技能挂载注记（节点级技能面收敛）
        // + 结构化输出工具注记（Agent 节点声明输出非空时）。
        let mounted_skills_note = req.skills.as_ref().filter(|s| !s.is_empty()).map(|skills| {
            format!(
                "[节点挂载技能] 本节点仅可使用以下技能（经 Skill 工具调用）：{}。",
                skills.join("、")
            )
        });
        let output_tool_note = req.output_tool.as_ref().map(|_| {
            format!(
                "[结构化输出] 完成任务后，你必须调用 {OUTPUT_TOOL_NAME} 工具提交最终输出；\
                     参数字段与类型必须严格符合该工具 schema 中声明的定义，不要以纯文本回答结果。"
            )
        });
        let agent_prompt = match (&req.agent_prompt, mounted_skills_note, output_tool_note) {
            (Some(p), Some(note), None) => Some(format!("{p}\n\n{note}")),
            (Some(p), None, Some(tool_note)) => Some(format!("{p}\n\n{tool_note}")),
            (Some(p), Some(note), Some(tool_note)) => Some(format!("{p}\n\n{note}\n\n{tool_note}")),
            (Some(p), None, None) => Some(p.clone()),
            (None, Some(note), None) => Some(note),
            (None, None, Some(tool_note)) => Some(tool_note),
            (None, Some(note), Some(tool_note)) => Some(format!("{note}\n\n{tool_note}")),
            (None, None, None) => None,
        };

        // 多模态输入：无图像时纯文本；有图像时经 `build_user_blocks` 映射为
        // Image / File 内容块（复用聊天附件映射逻辑）。
        let content = super::messages::build_user_blocks(&req.text, &req.images)?;

        // 受控工具面（M10d-2）：tool_allowlist=Some 显式白名单（语义路由/Loop
        // 判定全禁）；否则默认面 = 全量减编排域高危工具，`mcp_servers=Some` 时
        // 进一步收敛 MCP 面；`output_tool=Some` 追加合成输出工具（Agent 节点
        // 结构化输出）。均在 `start_run` 装配期经 `apply_tool_face` 生效。
        let input = RunInput {
            content,
            agent_prompt,
            model: req.model,
            temperature: req.temperature,
            max_output_tokens: req.max_tokens,
            tool_allowlist: req.tool_allowlist,
            blocked_tools: ORCHESTRATION_BLOCKED_TOOLS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            mcp_servers: req.mcp_servers,
            output_tool: req.output_tool,
            ..RunInput::default()
        };

        // 取消监听：编排 stop（或节点超时）置位令牌后，请求 run_host 协作中断
        // 活跃 run（中止进行中的模型/工具调用，事件流随后收尾）；回合结束后
        // 任务自行退出，未触发则 abort 回收。
        let cancel_watcher = tokio::spawn({
            let host = Arc::clone(&host);
            let cancel = cancel.clone();
            let node_session = id.to_string();
            async move {
                cancel.cancelled().await;
                host.cancel_run(&node_session);
                tracing::info!(node_session = %node_session, "编排节点取消：已请求中断 run");
            }
        });

        // 启动 run。节点会话独占，steering 入队视为异常（不应发生）。
        match host.start_run(id, input).await? {
            StartOutcome::Started => {}
            StartOutcome::Queued { .. } => {
                cancel_watcher.abort();
                return Err("编排节点会话忙碌：节点会话应独占，不应入队插话".to_string());
            }
            // 节点输入不带 force（Force 为用户交互面能力）；同独占违约防御。
            StartOutcome::Forced => {
                cancel_watcher.abort();
                return Err("编排节点会话忙碌：节点会话应独占，不应触发强推".to_string());
            }
        }
        // 装配期取消竞态：活跃令牌在 run 装配完成后才登记，watcher 可能落空——
        // 启动后补一刀（cancel_run 幂等，无活跃 run 时为空操作）。
        if cancel.is_cancelled() {
            host.cancel_run(id);
        }

        // 消费会话事件至终态（TurnEnd 收束）。
        let mut final_answer = String::new();
        let mut usage = UsageSnapshot::default();
        // 结构化输出捕获（output_tool=Some 时）：记录本回合最后一次 SubmitOutput
        // 调用的参数（非 object 参数忽略，视为未提交）。
        let mut output_payload: Option<Value> = None;
        // run 错误（Error 事件）：harness 语义 Error 后 AgentEnd 仍发
        // TurnEnd(model_error)，仅记录等 TurnEnd 收束，避免留下后台 run。
        let mut turn_err: Option<String> = None;
        loop {
            let event = match rx.recv().await {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(node_session = %id, dropped = n, "编排节点事件订阅滞后");
                    // TurnEnd 可能落在被丢弃区间：run 已收尾则直接结束。
                    if host.is_busy(id).is_none() {
                        break;
                    }
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            match event {
                SessionEvent::AssistantDelta { text } => {
                    if let Some(tx) = &req.delta_events {
                        let _ = tx.send(text);
                    }
                }
                SessionEvent::AssistantMessage { text, .. } => final_answer = text,
                SessionEvent::ToolStart { name, args, .. } => {
                    tracing::debug!(node_session = %id, tool = %name, "编排节点工具调用开始");
                    if name == OUTPUT_TOOL_NAME && args.is_object() {
                        output_payload = Some(args);
                    }
                    if let Some(tx) = &req.tool_events {
                        let _ = tx.send(ToolCallTrace {
                            tool: name,
                            phase: "started",
                            status: None,
                            ts: chrono::Utc::now().to_rfc3339(),
                        });
                    }
                }
                SessionEvent::ToolEnd {
                    name,
                    is_error,
                    reason,
                    ..
                } => {
                    tracing::debug!(
                        node_session = %id,
                        tool = %name,
                        is_error = %is_error,
                        reason = ?reason,
                        "编排节点工具调用完成"
                    );
                    if let Some(tx) = &req.tool_events {
                        let _ = tx.send(ToolCallTrace {
                            tool: name,
                            phase: "finished",
                            status: Some(if is_error { "error" } else { "ok" }.to_string()),
                            ts: chrono::Utc::now().to_rfc3339(),
                        });
                    }
                }
                SessionEvent::RunEnd {
                    outcome,
                    errors,
                    usage: snapshot,
                    ..
                } => {
                    // run 终态单帧：模型错误取 errors 详情，中断记 info。
                    if outcome == "model_error" {
                        turn_err = Some(
                            errors
                                .iter()
                                .flatten()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                    } else if outcome == "interrupted" {
                        tracing::info!(node_session = %id, "编排节点回合被中断");
                    }
                    usage = snapshot;
                    break;
                }
                SessionEvent::PermissionRequired { request } => {
                    // 编排节点无人值守：权限请求无法弹出审批卡，仅记录供排查。
                    tracing::info!(
                        node_session = %id,
                        tool = %request.tool_name,
                        reason = %request.reason,
                        "编排节点请求工具权限（无人值守上下文）"
                    );
                }
                _ => {}
            }
        }
        cancel_watcher.abort();
        if let Some(message) = turn_err {
            return Err(message);
        }
        if cancel.is_cancelled() {
            return Err("已取消".to_string());
        }
        Ok((final_answer, usage, output_payload))
    }
}

/// [`OrchestrationTurnHost`] 端口实现：转发到 [`SessionService`] 的固有方法
/// （会话装配能力强绑定其私有状态，实现留在会话域）。
impl OrchestrationTurnHost for SessionService {
    fn run_for_orchestration<'a>(
        &'a self,
        id: &'a str,
        req: OrchestrationTurnRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<OrchestrationTurnOutput, String>> + Send + 'a>> {
        Box::pin(SessionService::run_for_orchestration(self, id, req, cancel))
    }

    fn create_session<'a>(
        &'a self,
        workspace_path: Option<&'a str>,
        session_type: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<crate::sessions::SessionInfo, String>> + Send + 'a>>
    {
        // 过渡（P4 下传 Identity）：沿用进程级当前用户解析分区。
        let partition = self.partition_for_current();
        Box::pin(async move { self.create(&partition, workspace_path, session_type).await })
    }

    fn delete_session<'a>(
        &'a self,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'a>> {
        // 编排节点回收属系统内部清理，不走用户两段式（归档 → 彻底删除）。
        let partition = self.partition_for_current();
        Box::pin(async move { self.delete_internal(&partition, id).await })
    }
}
