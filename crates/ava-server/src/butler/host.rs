//! 总管家宿主（ButlerHost）：butler 常驻会话的装配与恢复（设计 §5.1 / §5.10）。

use std::sync::Arc;

use tokio::sync::RwLock;

use crate::seat::SeatOwner;
use crate::sessions::SessionService;

/// butler 会话类型标识（`sessions_meta.json` 的 `session_type`；主列表对
/// 该类型排除，悬浮窗专属视图）。
pub const BUTLER_SESSION_TYPE: &str = "butler";

/// 总管家宿主：持 butler 会话单例 id。M1-① 承担启动期恢复/创建（§5.10：
/// 恢复 butler 会话 → 挂起待唤醒）；roster 对账（§5.3.1）、心跳内置任务与
/// 事件源投递按设计 §9 分期接入本宿主。
pub struct ButlerHost {
    /// 座位归属（P5）：butler 会话的检索/创建/对账一律走座位分区。
    seat: Arc<SeatOwner>,
    session_id: RwLock<Option<String>>,
}

impl ButlerHost {
    /// 启动装配（设计 §5.10）：已有 butler 会话 → `get_or_load_handle` 恢复
    /// 激活（resume 语义）；无 → 创建（create 路径即激活 startup）。全平台
    /// 唯一：meta 按类型检索，重复调用返回现有实例的 id。
    ///
    /// 恢复/创建后执行重启对账（§5.3.1）：worker 状态权威在 transcript（D4），
    /// 台账只是投影，对账失败仅告警不阻断装配。
    pub async fn ensure(
        svc: &Arc<SessionService>,
        seat: Arc<SeatOwner>,
    ) -> Result<Arc<Self>, String> {
        let partition = seat.partition();
        let id = match svc.find_session_id_by_type(partition, BUTLER_SESSION_TYPE) {
            Some(id) => {
                svc.get_or_load_handle(partition, &id).await?;
                tracing::info!(session = %id, "butler 会话已恢复（常驻挂起待唤醒）");
                id
            }
            None => {
                let info = svc.create(partition, None, BUTLER_SESSION_TYPE).await?;
                tracing::info!(session = %info.id, "butler 会话已创建（常驻挂起待唤醒）");
                info.id
            }
        };
        reconcile(svc, &seat, &id);
        Ok(Arc::new(Self {
            seat,
            session_id: RwLock::new(Some(id)),
        }))
    }

    /// butler 会话 id（`ensure` 之后恒有值；事件源投递与工具门禁消费）。
    pub async fn session_id(&self) -> Option<String> {
        self.session_id.read().await.clone()
    }

    /// 座位归属（常驻组件装配时取用，保证与宿主同一分区）。
    pub fn seat(&self) -> &Arc<SeatOwner> {
        &self.seat
    }
}

/// 重启对账（§5.3.1）：roster 投影 ↔ 会话 meta 权威核对（孤儿 → Failed、
/// 漏账 → 补登记）。失败仅告警：台账是投影，不阻断 butler 装配。
fn reconcile(svc: &SessionService, seat: &SeatOwner, butler_id: &str) {
    let store = super::roster::RosterStore::new_in(seat.partition());
    let sessions = svc.delegation_map();
    match store.mutate(|r| Ok(super::roster::reconcile_impl(r, &sessions, butler_id))) {
        Ok(report) if !report.is_empty() => tracing::info!(
            orphaned = ?report.orphaned,
            adopted = ?report.adopted,
            "butler 台账重启对账完成",
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "butler 台账重启对账失败（不阻断装配）"),
    }
}
