// 投影契约（Phase 3）：镜像 Rust 侧 `ava-harness::transcript::projection`
// 的 ProjectionSnapshot / ProjectionDelta（projection_baseline /
// projection_delta 帧 wire 形状，由 Rust 侧 event_tests.rs 快照锁定）。
//
// 语义：WS 订阅即发 projection_baseline（全投影整体值 + 水位），此后仅接受
// as_of_seq 更大的 projection_delta（单键 whole-value）——订阅先于快照读取
// 的缓冲窗口内，陈旧 delta 按水位丢弃防回退。

/** 投影键（镜像 ProjectionKey，snake_case wire）。 */
export type ProjectionKey = "context_usage" | "turn_stats";

/** 轮次与 token 累计统计视图（镜像 TurnStatsView；goal 资源闸门读数）。
 *  前端当前无独立消费方（goal 浮层走 goal_updated 通知），类型先行锚定 wire。 */
export interface TurnStatsView {
  turns_executed: number;
  tokens_used: number;
}

/** 投影基线快照（连接建立时各投影整体值 + 水位）。 */
export interface ProjectionSnapshot {
  /** 快照水位：基线折叠处的 transcript 行数。 */
  as_of_seq: number;
  /** 各投影整体值（无值投影为 null；BTreeMap 键序确定性由 Rust 侧保证）。 */
  values: Partial<Record<ProjectionKey, unknown>>;
}

/** 投影增量（单键 whole-value 变更 + 水位；视图未变的键不推送）。 */
export interface ProjectionDelta {
  /** 变更的投影键。 */
  key: ProjectionKey;
  /** delta 水位（折叠该事件后的 transcript 行数）。 */
  as_of_seq: number;
  /** 变更后整体值（无值为 null）。 */
  value: unknown;
}
