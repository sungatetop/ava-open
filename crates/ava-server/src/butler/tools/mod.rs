//! butler 专属工具面（设计 §5.2 / §5.6 / D2 / D11 / D12）。
//!
//! 十一件 scoped 工具：`create_session` / `send_message_to_session`（核心派发
//! 两件）+ `list_workspaces` / `list_sessions`（落点盘点与进度查询）/
//! `create_workspace`（隔离工作空间）/ `resolve_approval`（代批回填）/
//! `send_message_to_user`（分级通知）/ `cancel_worker`（中止监督，A1-2）/
//! `team_member_card` / `team_summary_card`（组队结构化卡片，ADR-013 D1 阶段 B）/
//! `list_teams`（团队盘点与任务看板查询，ADR-013 D1 阶段 A）。
//! **身份即授权**（D3）：工具集仅在
//! `session_type == "butler"` 的会话装配（`handle_assembly` 注入点），其他
//! 会话结构性不可见。注：定时任务增查改删四件为公共工具面（不属 butler 专属，
//! 所有智能体会话共用），已下沉 `crate::task_tools` 全会话注入。
//! 风险标注 low（dsh scoped 工具范式——Lead 派发免审批），
//! 代批安全由「安全纪律提示词（软约束）+ 高危硬护栏（§5.6 deny-by-default）」
//! 双层治理承担，不依赖工具层审批。

mod cancel_worker;
mod create_session;
mod create_workspace;
mod list_sessions;
mod list_teams;
mod list_workspaces;
mod read_team_messages;
mod resolve_approval;
mod send_message;
mod send_message_to_user;
mod team_member_card;
mod team_summary_card;

use std::path::Path;
use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure};
use ava_harness::transcript::UserPartition;
use ava_providers::ContentBlock;
use serde_json::{json, Value};

use crate::agent_team::AgentTeamService;
use crate::approval::WsApprover;
use crate::butler::conversation::ConversationEntry;
use crate::butler::notification::Notifier;
use crate::sessions::SessionService;
use crate::workspaces::WorkspaceService;

/// butler 工具集运行时依赖（main 装配期经 `SessionService::attach_butler_deps`
/// 回填；未装配 = 但ler 会话无派发工具面）。
pub struct ButlerDeps {
    /// 全局审批桥（worker 未决审批的回填入口，§5.6）。
    pub ws_approver: Arc<WsApprover>,
    /// 工作空间注册表（`create_workspace` 登记，D11）。
    pub workspaces: Arc<WorkspaceService>,
    /// L2/L3 通知聚合器（§5.5 M1 子集；`send_message_to_user` 广播前置过滤）。
    pub notifier: Arc<Notifier>,
    /// 智能体团队服务（`list_teams` 团队盘点/详情查询，ADR-013 D1 阶段 A）。
    pub agent_teams: Arc<AgentTeamService>,
}

/// 装配 butler 全部专属工具（仅在但ler 会话的 `build_run_handle` 调用）。
///
/// 工具持 `Weak<SessionService>`（upgrade 于执行时；避免 svc → runtime →
/// 工具 → svc 引用成环）与 `butler_session_id`（派发归属登记，D3）。
pub(crate) fn build_all(
    svc: &SessionService,
    partition: &UserPartition,
    butler_session_id: &str,
    deps: &ButlerDeps,
) -> Vec<Arc<dyn AgentTool>> {
    let svc_weak = svc.weak_self().unwrap_or_else(|| {
        tracing::warn!("butler 工具装配时 weak_self 未回填，工具执行将不可用");
        Weak::new()
    });
    // butler 会话分区即座位分区（P5）：工具落盘/查询一律显式携带。
    let partition = Arc::new(partition.clone());
    vec![
        Arc::new(create_session::CreateSessionTool::new(
            svc_weak.clone(),
            butler_session_id.to_string(),
            Arc::clone(&deps.notifier),
            Arc::clone(&partition),
        )),
        Arc::new(send_message::SendMessageTool::new(
            svc_weak.clone(),
            Arc::clone(&partition),
        )),
        Arc::new(list_sessions::ListSessionsTool::new(
            svc_weak.clone(),
            Arc::clone(&partition),
        )),
        Arc::new(list_workspaces::ListWorkspacesTool::new(
            Arc::clone(&deps.workspaces),
            crate::sessions::default_workspace_for(&partition)
                .to_string_lossy()
                .to_string(),
            Arc::clone(&partition),
        )),
        Arc::new(create_workspace::CreateWorkspaceTool::new(
            Arc::clone(&deps.workspaces),
            Arc::clone(&partition),
        )),
        Arc::new(resolve_approval::ResolveApprovalTool::new(
            svc_weak.clone(),
            Arc::clone(&deps.ws_approver),
        )),
        Arc::new(send_message_to_user::SendMessageToUserTool::new(
            svc_weak.clone(),
            Arc::clone(&deps.notifier),
            Arc::clone(&partition),
        )),
        Arc::new(team_member_card::TeamMemberCardTool::new(
            Arc::clone(&deps.notifier),
            Arc::clone(&partition),
        )),
        Arc::new(team_summary_card::TeamSummaryCardTool::new(
            Arc::clone(&deps.notifier),
            Arc::clone(&partition),
        )),
        Arc::new(cancel_worker::CancelWorkerTool::new(
            svc_weak,
            Arc::clone(&partition),
        )),
        Arc::new(read_team_messages::ReadTeamMessagesTool::new(
            Arc::clone(&deps.agent_teams),
            Arc::clone(&partition),
        )),
        Arc::new(list_teams::ListTeamsTool::new(
            Arc::clone(&deps.agent_teams),
            partition,
        )),
    ]
}

/// 文本结果归一：`content` = 渲染文本（模型面），`details` = 结构化 value（UI/日志面）。
pub(super) fn text_result(text: String, details: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text }],
        details,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 提取字符串参数（缺失/类型不符返回 `None`）。
pub(super) fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// 广播 `butler_conversation` 事件（对话日志条目的实时投影；卡片等结构化
/// 条目同样经此通道到达前端，前端按 entry.id 去重/替换实现卡片更新）。
/// 无订阅者静默丢弃——对话日志本体是唯一权威，广播只做实时加速。
pub(super) fn broadcast_entry(notifier: &Notifier, entry: &ConversationEntry) {
    let payload = json!({ "type": "butler_conversation", "entry": entry });
    if let Err(err) = notifier.event_sender().send(payload) {
        tracing::debug!(error = %err, "butler_conversation 无订阅者，丢弃");
    }
}

/// upgrade 共享会话服务（工具执行前置）。
pub(super) fn butler_svc(
    weak: &Weak<SessionService>,
    tool: &str,
) -> Result<Arc<SessionService>, ToolFailure> {
    weak.upgrade().ok_or_else(|| {
        ToolFailure::message(format!(
            "{tool}: session service released (butler session destroyed)"
        ))
    })
}

/// 任务摘要截断（会话标题 / 通知 title 缺省）：按字符数截断，边界安全。
pub(super) fn truncate_title(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    format!("{}…", flat.chars().take(max_chars).collect::<String>())
}

/// 工作空间名合法性：`[A-Za-z0-9_-]{1,64}`（防路径逃逸与非法文件名字符）。
pub(super) fn valid_workspace_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 取工作空间路径（已注册或存在即用；`None` = 当前激活工作空间，未选择时回落
/// 数据目录隔离区缺省工作空间）。
///
/// M1 简化：不强制「已注册」校验（worker 会话按路径建 store 即隔离）；缺省
/// 为 `<AVA_HOME>/workspaces/default_workspace`（幂等创建，避免进程启动目录）。
pub(super) fn resolve_workspace_in(partition: &UserPartition, specified: Option<&str>) -> String {
    if let Some(ws) = specified {
        return ws.to_string();
    }
    // 只读感知：优先落在当前激活工作空间（目录仍存在才采信，避免陈旧路径）。
    if let Some(active) =
        crate::butler::workspace_switch::read_active_workspace(partition.data_dir())
    {
        if Path::new(&active).is_dir() {
            return active;
        }
    }
    // butler 座位分区（P5）：缺省隔离区按座位分区解析。
    let dir = crate::sessions::default_workspace_for(partition);
    std::fs::create_dir_all(&dir).ok();
    dir.to_string_lossy().to_string()
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
