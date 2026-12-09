//! `approval_proxy` — 审批代理（设计 §5.6 / D12）。
//!
//! 全局 `PermissionRequired` 观察者（经 `SessionService::attach_approval_tap`
//! 惰性装配）：台账中非终态 worker 会话的审批请求组装为「审批信件」投递
//! butler 会话（`send_delegated`，`RunSource::Delegated` 审计）。但ler 收信后
//! 按安全纪律裁决：
//!
//! - 允许代批 → `resolve_approval(approve)`（硬护栏在工具层强制，§5.6）；
//! - 需用户裁决 → `send_message_to_user(L4)` 指明哪个会话需要审批（升级=指路，
//!   不用 AskUserQuestion；用户点击通知卡片跳 worker 会话用既有审批卡处理，
//!   处理结果经既有结算链路回灌）。
//!
//! 门禁：仅台账 worker（非终态）转发；但ler 自环与普通会话（用户直接交互，
//! 用户本人在线裁决）一律跳过。

use std::sync::Arc;

use ava_harness::transcript::UserPartition;

use crate::session_run::SessionEvent;
use crate::sessions::SessionService;

use super::roster::{ApprovalPolicy, RosterStore};

/// 装配全局审批观察者（main 装配期调用一次，`ButlerHost::ensure` 之后）。
/// 座位分区显式传入（P5）：台账与 kill switch 均按该分区读写。
pub fn attach(svc: &Arc<SessionService>, butler_session_id: String, partition: Arc<UserPartition>) {
    let tap_svc = Arc::clone(svc);
    svc.attach_approval_tap(Arc::new(move |session_id, event| {
        handle_request(&tap_svc, &partition, &butler_session_id, session_id, event);
    }));
}

/// `PermissionRequired` 处理：门禁（台账 worker 非终态）→ 后台组装审批信件。
///
/// 门禁在同步闭包内完成（roster 内存读 + 自环检查），信件投递
/// （send_delegated 走 run 编排）交 tokio::spawn，不阻塞事件广播。
fn handle_request(
    svc: &Arc<SessionService>,
    partition: &UserPartition,
    butler_session_id: &str,
    session_id: &str,
    event: &SessionEvent,
) {
    let SessionEvent::PermissionRequired { request } = event else {
        return;
    };
    // 自环门禁：但ler 自身 Full 档不应产生审批，防御性跳过。
    if session_id == butler_session_id {
        return;
    }
    // 台账门禁：仅但ler 派发的 worker（非终态）转发；无 tool_call_id 的审批
    // 无法回填，同样跳过。
    let Some(tool_call_id) = request.tool_call_id.clone() else {
        return;
    };
    // kill switch 门禁（§5.5）：紧急停止时代理信件不投递——用户直接在 worker
    // 会话的审批卡处理（600s 超时 Deny 兜底不变）。
    if super::attention::AttentionStore::new_in(partition)
        .load()
        .kill_switch
    {
        return;
    }
    let worker = match RosterStore::new_in(partition).worker(session_id) {
        Ok(Some(worker)) => worker,
        _ => return,
    };
    if worker.status.is_terminal() {
        return;
    }
    let command = request
        .arguments
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let letter = build_letter(&ApprovalRequest {
        session_id: session_id.to_string(),
        worker_title: worker.title,
        tool_name: request.tool_name.clone(),
        command,
        arguments: request.arguments.to_string(),
        reason: request.reason.clone(),
        policy: worker.approval_policy,
        tool_call_id: tool_call_id.clone(),
    });
    let svc = Arc::clone(svc);
    let butler_session_id = butler_session_id.to_string();
    let session_id = session_id.to_string();
    tokio::spawn(async move {
        match super::letter::deliver(&svc, &butler_session_id, letter).await {
            Ok(()) => {
                tracing::info!(
                    session_id,
                    butler = %butler_session_id,
                    tool_call_id,
                    "审批信件已投递但ler"
                );
            }
            Err(err) => {
                // 不重试：信件投递失败仅留痕；审批等待有 600s 超时兜底
                // （超时 Deny，引擎回合不悬挂），用户侧可按 pending 审批卡恢复。
                tracing::warn!(
                    session_id,
                    butler = %butler_session_id,
                    tool_call_id,
                    error = %err,
                    "审批信件投递失败（审批卡仍可由用户直接处理）"
                );
            }
        }
    });
}

/// 一次审批请求的素材（tap 同步闭包内组装，spawn 后 owned 投递）。
struct ApprovalRequest {
    session_id: String,
    worker_title: String,
    tool_name: String,
    /// shell 命令参数（存在时优先于原始 arguments 呈现）。
    command: Option<String>,
    /// 原始参数串（无 command 时的回退摘要）。
    arguments: String,
    reason: String,
    policy: ApprovalPolicy,
    tool_call_id: String,
}

/// 审批信件文本（D12：通知是哪个会话需要审批，附工具/风险/一句话建议）。
/// 但ler 以 tool_call_id 调用 `resolve_approval` 代批，或 `send_message_to_user(L4)`
/// 升级指路。
fn build_letter(req: &ApprovalRequest) -> String {
    let args_summary = super::tools::truncate_title(
        req.command.as_deref().unwrap_or(req.arguments.as_str()),
        200,
    );
    let policy_text = match req.policy {
        ApprovalPolicy::Auto => "auto（允许按安全纪律代批）",
        ApprovalPolicy::Escalate => "escalate（一律升级，不代批）",
    };
    let session_id = &req.session_id;
    let worker_title = &req.worker_title;
    let tool_name = &req.tool_name;
    let tool_call_id = &req.tool_call_id;
    let reason = if req.reason.trim().is_empty() {
        "（未说明）"
    } else {
        req.reason.as_str()
    };
    format!(
        "[审批请求] worker 会话 {session_id}（{worker_title}）请求审批。\n\
         审批 id：{tool_call_id}\n\
         工具：{tool_name}\n\
         命令/参数：{args_summary}\n\
         请求理由：{reason}\n\
         审批策略：{policy_text}\n\
         请依据安全纪律裁决：命中「允许代批」条款可用 resolve_approval(approve) \
         （reason 引用条款编号）；命中高危硬护栏、策略为 escalate 或不确定时\
         不要代批——用 send_message_to_user(L4) 提醒用户到该会话的审批卡处理。"
    )
}

#[cfg(test)]
#[path = "approval_proxy_tests.rs"]
mod tests;
