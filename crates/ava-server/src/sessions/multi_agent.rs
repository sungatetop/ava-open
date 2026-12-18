//! [`MultiAgentHost`] 端口实现（S6/A-6 三链路统一入口的服务端桥）。
//!
//! [`SessionService`] 经此端口向 `ava-agents` 侧（群聊唤醒、后续团队调度 /
//! 编排迁移）暴露「向会话提交一轮成员输入」的能力：内部直接委托
//! [`SessionRuntime::submit`]（S5 统一入口，S6c 起按 [`MemberKind`] 分流
//! lane），busy 降级插话 / steering 队列 / 广播路由全部复用既有路径，行为等价。

use std::future::Future;
use std::pin::Pin;

use ava_harness::agents::{MemberKind, MemberSpec, MultiAgentHost, TurnDisposition, TurnHandle};

use super::runtime::SubmitLane;
use super::{SendOutcome, SessionService};
use crate::session_run::RunSource;

impl MultiAgentHost for SessionService {
    fn spawn_member<'a>(
        &'a self,
        spec: MemberSpec,
    ) -> Pin<Box<dyn Future<Output = Result<TurnHandle, String>> + Send + 'a>> {
        Box::pin(async move {
            let MemberSpec {
                session_id,
                text,
                model,
                kind,
            } = spec;
            // lane 分流（S6c）：MemberKind ↔ SubmitLane 一一映射，通用策略在
            // `SessionRuntime::submit` 内按 lane 落地。
            let lane = match kind {
                MemberKind::Default => SubmitLane::Default,
                MemberKind::GroupChat => SubmitLane::GroupChat,
            };
            // 程序化路径（群聊唤醒 / 团队调度，无请求身份上下文）：座位分区解析。
            let partition = self.partition_for_current();
            let outcome = self
                .runtime
                .submit(
                    self,
                    &partition,
                    &session_id,
                    text,
                    model,
                    None,
                    None,
                    vec![],
                    vec![],
                    None,
                    lane,
                    // 成员通道走用户语义（无人值守提问已由 TeamUnattendedAsker 降级）。
                    RunSource::User,
                    // 成员通道不发强推（Force 语义为用户交互面能力）。
                    false,
                )
                .await?;
            Ok(TurnHandle {
                session_id,
                disposition: match outcome {
                    SendOutcome::Started => TurnDisposition::Started,
                    SendOutcome::Queued { item_id } => TurnDisposition::Queued { item_id },
                    // 成员通道不发 force（上一行固定 false）；防御性收敛——
                    // Forced 亦代表输入将作为独立新回合消费。
                    SendOutcome::Forced => TurnDisposition::Started,
                },
            })
        })
    }
}
