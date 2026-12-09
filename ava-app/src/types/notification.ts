// 消息通知中心领域类型。
// 数据源：ava_square 通知信箱，经 ava-server /v1/notifications/* 代理透传（见
// ava_square/docs/design/notification-center-design.md §4.1 / §7.3）。

/** 通知级别（映射级别色点 / toast 强调 / OS 通知策略）。 */
export type NotificationLevel = "info" | "success" | "warning" | "critical";

/** 单条通知（square 透传格式；时间均为 Unix 秒）。 */
export interface NotificationItem {
  id: string;
  title: string;
  body: string;
  level: NotificationLevel;
  /** 预留分类（system / announcement / maintenance / credit / skill），前端仅用于展示。 */
  category: string;
  /** 可选跳转目标（`ava://` 协议，见设计文档 §7.3；无法解析则忽略）。 */
  link: string | null;
  /** JSON 扩展字段（如 `{"credits": 100}`），客户端可忽略。 */
  payload: string | null;
  /** 发布时间（Unix 秒）。 */
  published_at: number;
  /** 过期时间（Unix 秒；null = 永不过期）。 */
  expire_at: number | null;
  /** 已读时间（Unix 秒；null = 未读）。 */
  read_at: number | null;
}
