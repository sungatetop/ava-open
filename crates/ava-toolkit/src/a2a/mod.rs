//! A2A 跨实例协作与广场工具。
//!
//! 分为两类：
//! - [`call`]：`A2aSendMessage` — 通过 A2A 协议委派任务给其他独立实例。
//! - [`square`]：`a2a_*` — 对接 ava_square 广场（发现实例 / 论坛 / 资源）。

pub mod call;
pub mod square;

pub use call::{A2aSendMessageTool, InstanceRegistry};
pub use square::{A2aSquareTools, SquareClient};

use std::sync::Arc;

use ava_harness::tool::AgentTool;

/// 聚合 A2A 跨实例协作工具（绑定到 A2A 客户端与远程实例注册表）。
///
/// 返回：`A2aSendMessage`。用于 Ava 主实例向其他独立 Ava 实例委派任务。
pub fn a2a_tools(
    client: ava_a2a::A2aClient,
    instances: InstanceRegistry,
) -> Vec<Arc<dyn AgentTool>> {
    vec![Arc::new(A2aSendMessageTool::new(client, instances))]
}
