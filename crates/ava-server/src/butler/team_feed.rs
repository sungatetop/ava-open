//! `team_feed` — 团队运行摘要回流 sink（ADR-010 D2）。
//!
//! `agent_team::feed::ButlerFeed` 只组装信件文本并调用 sink；sink 由 butler 侧
//! 在座位装配期注入（`activation::activate`），内部收口三件事：
//! 1. 座位失效丢弃（切号/登出后旧座位不再投递，避免跨用户写入）；
//! 2. kill switch 门禁（紧急停止抑制信件，对齐结算信件语义）；
//! 3. `letter::deliver` 投递（空闲启动 run / 运行中 steering 插话）；
//!    投递失败仅留痕不重试（对齐既有信件 M1 语义）。

use std::sync::Arc;

use crate::agent_team::feed::FeedSink;
use crate::seat::SeatOwner;
use crate::sessions::SessionService;

/// 构造团队摘要投递 sink（座位装配期注入 `agent_team::feed::ButlerFeed`）。
pub(crate) fn sink(
    svc: Arc<SessionService>,
    butler_session_id: String,
    seat: Arc<SeatOwner>,
) -> FeedSink {
    Arc::new(move |brief| {
        let svc = Arc::clone(&svc);
        let butler_session_id = butler_session_id.clone();
        let seat = Arc::clone(&seat);
        tokio::spawn(async move {
            if !seat.is_active() {
                return;
            }
            if crate::butler::attention::AttentionStore::new_in(seat.partition())
                .load()
                .kill_switch
            {
                tracing::info!("kill switch 生效，团队摘要信件已抑制");
                return;
            }
            match super::letter::deliver(&svc, &butler_session_id, brief).await {
                Ok(()) => {
                    tracing::debug!(butler = %butler_session_id, "团队摘要信件已投递");
                }
                Err(err) => {
                    tracing::warn!(butler = %butler_session_id, error = %err, "团队摘要信件投递失败（不重试）");
                }
            }
        });
    })
}
