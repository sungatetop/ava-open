//! 座位装配（P5，方案 §3.5）：登录态建立/恢复后激活 butler 常驻链。
//!
//! 启动期（登录态恢复）与登录/切号回调共用本函数，保证两条路径装配顺序一致：
//! [`ButlerHost::ensure`](super::ButlerHost::ensure) → 事件源监听 → 审批代理 →
//! 心跳/presence → 文件监听 → IM 入站。全部组件显式持 [`SeatOwner`]，不读进程级
//! 当前用户。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::agent_team::AgentTeamService;
use crate::channels::ChannelService;
use crate::seat::SeatOwner;
use crate::sessions::SessionService;

/// 广播 butler 激活状态事件（UX 评审 P0-1）：激活流转经 channels 事件总线
/// 送达前端，渲染差异化状态条——此前激活失败仅 `eprintln!`/日志，前端只显示
/// 统一的「管家尚未就绪，稍后自动重试」并无限轮询，用户不知道缺什么、
/// 没有「去配置」入口。广播失败（无订阅者/通道关闭）仅记 debug，不影响装配。
fn broadcast_state(channels: &ChannelService, state: &str, reason: Option<&str>) {
    let payload = serde_json::json!({
        "type": "butler_activation",
        "state": state,
        "reason": reason,
        "ts": crate::utils::now_str(),
    });
    if let Err(error) = channels.event_sender().send(payload) {
        tracing::debug!(%error, state, "butler_activation 事件广播失败（无订阅者）");
    }
}

/// 记录装配失败并广播（座位状态与事件广播同步更新，前端轮询发现端点也能
/// 拿到失败原因，覆盖 WS 事件在连接建立前丢失的窗口）。
fn report_failure(channels: &ChannelService, seat: &SeatOwner, reason: String) {
    seat.set_activation_error(Some(reason.clone()));
    broadcast_state(channels, "failed", Some(&reason));
}

/// 按座位装配常驻链（幂等：butler 会话按类型检索，重复装配不重复创建）。
///
/// 座位变更与默认模型配置后均可调用；同一 uid 重复登录由
/// [`SeatSlot::bind`](crate::seat::SeatSlot::bind) 判定为未变更。
// 激活临界区必须跨完整异步装配过程，防止并发触发重复挂接常驻任务。
#[allow(clippy::await_holding_invalid_type)]
pub async fn activate(
    sessions: &Arc<SessionService>,
    channels: &Arc<ChannelService>,
    agent_teams: &Arc<AgentTeamService>,
    seat: Arc<SeatOwner>,
) -> Result<(), String> {
    if !seat.is_active() || seat.butler_activated.load(Ordering::Acquire) {
        return Ok(());
    }
    // 登录回调与默认模型更新可能并发触发；同座位串行装配，成功后重复调用直接返回。
    let _activation_guard = seat.butler_activation_lock.lock().await;
    if !seat.is_active() || seat.butler_activated.load(Ordering::Acquire) {
        return Ok(());
    }

    let host = match super::ButlerHost::ensure(sessions, Arc::clone(&seat)).await {
        Ok(host) => host,
        Err(e) => {
            // 典型原因：新用户尚未配置默认模型（「未找到默认模型对应的 Provider」）。
            // 失败原因同时落座位状态（发现端点可查）与事件总线（前端状态条）。
            let reason = format!("butler host init: {e}");
            tracing::warn!(owner = %seat.uid(), %reason, "butler 激活失败");
            report_failure(channels, &seat, reason.clone());
            return Err(reason);
        }
    };
    let Some(id) = host.session_id().await else {
        // 防御分支不再静默（UX 评审 P2-7 / P0-1③）：`ensure` 之后会话 id 恒有值，
        // 走到这里属装配异常，必须留下失败痕迹并让前端可见。
        let reason = "butler 会话 id 检索为空，装配中止".to_string();
        tracing::warn!(owner = %seat.uid(), %reason, "butler 激活异常");
        report_failure(channels, &seat, reason.clone());
        return Err(reason);
    };
    let partition = Arc::new(seat.partition().clone());
    super::events::attach(sessions, id.clone(), Arc::clone(&seat));
    super::approval_proxy::attach(sessions, id.clone(), Arc::clone(&partition));
    super::heartbeat::spawn(
        Arc::clone(sessions),
        id.clone(),
        channels.event_sender(),
        Arc::clone(&seat),
    );
    super::file_watch::spawn(Arc::clone(sessions), id.clone(), Arc::clone(&seat));
    // 团队运行摘要回流（ADR-010 D2）：sink 注入 agent_team 摘要出口，信件文本
    // 由 agent_team 组装，投递细节（座位校验 / kill switch / letter 通道）在此收口。
    agent_teams.set_feed_sink(super::team_feed::sink(
        Arc::clone(sessions),
        id.clone(),
        Arc::clone(&seat),
    ));
    super::im_inbound::spawn(
        Arc::clone(sessions),
        id,
        channels.subscribe_im_inbound(),
        Arc::clone(&seat),
    );
    seat.butler_activated.store(true, Ordering::Release);
    // 成功即清空失败状态：前端状态条从「装配失败」收敛为就绪。
    seat.set_activation_error(None);
    broadcast_state(channels, "ready", None);
    Ok(())
}
