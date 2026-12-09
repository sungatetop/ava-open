/**
 * butler 总管家悬浮窗领域类型（§5.9 信息架构 / §5.5 注意力分级）。
 */

/** butler_notice 事件的信箱条目投影（单一来源：聚合摘要等系统通报——管家
 *  发言不走信箱，直接进对话流 ButlerStreamEntry，避免双写）。 */
export interface ButlerInboxItem {
  /** 本地去重 id（ts + title 合成）。 */
  id: string;
  /** 注意力级别：L2 应用内 / L3 系统级 / L4 升级必达。 */
  level: string;
  title: string;
  body: string;
  /** 关联会话（worker session_id；聚合摘要为 null）。 */
  sessionId: string | null;
  /** 建议的后续动作（FR-4.2；非空时信箱出现「转委派」按钮）。 */
  suggestion: string | null;
  /** butler 会话 id（转委派按钮把指令回发给总管家；未知为 null）。 */
  butlerSessionId: string | null;
  /** 服务端时间戳（毫秒字符串）。 */
  ts: string;
}

/** 对话流条目（butler_conversation 实时事件附带转委派扩展字段；日志回读的
 *  条目没有这些字段——视为 undefined，仅 L4 强调卡使用）。 */
export type ButlerStreamEntry = ButlerConversationEntry & {
  /** L4 升级附带的一键转委派建议（直接下发给总管家执行）。 */
  suggestion?: string | null;
  /** 总管家常驻会话 id（转委派消息的目标）。 */
  butlerSessionId?: string | null;
};

/** 管家产物（Present 宣告的交付坐标；工作台「产物」区数据源）。
 *  只存坐标不复制内容，点击复用 Canvas 文件预览打开。 */
export interface ButlerPresentedFile {
  /** 文件绝对路径（或相对工作区路径）。 */
  path: string;
  /** 展示路径（工作区内相对路径）。 */
  display?: string;
  /** 模型给的一句话说明。 */
  description?: string;
  /** 产出该文件的会话 id（总管家自身 or worker）。 */
  sessionId?: string;
  /** 登记时间（毫秒字符串）。 */
  ts: string;
}

/** 静默时段（HH:MM，允许跨午夜：start > end 表示跨天区间）。 */
export interface ButlerQuietHours {
  start: string;
  end: string;
}

/** 成本预算（对齐后端 `BudgetConfig`；金额一律整数分，`0` = 该维度不限）。 */
export interface ButlerBudget {
  /** 单日派发上限（0 = 不限，后端硬顶 200）。 */
  max_dispatches_per_day: number;
  /** 软成本阈值（分）。 */
  soft_cost_cents: number;
  /** 硬成本阈值（分）。 */
  hard_cost_cents: number;
  /** 软时长阈值（worker 累计运行分钟）。 */
  soft_minutes: number;
  /** 硬时长阈值（分钟）。 */
  hard_minutes: number;
}

/** 当日消耗（只读运行态，自然日滚动）。 */
export interface ButlerSpend {
  /** 消耗计数所属自然日（YYYY-MM-DD）。 */
  date: string;
  /** 当日派发数。 */
  dispatches: number;
  worker_tokens: number;
  worker_cost_cents: number;
  worker_minutes: number;
  worker_tool_calls: number;
  own_tokens: number;
  own_cost_cents: number;
}

/** 一次性授权（A3-3；缺省关闭，仅提示词语义）。 */
export interface ButlerAutoProposal {
  enabled: boolean;
  /** 允许直接执行的提案类别（自由文本）。 */
  categories: string[];
}

/** 注意力设置（对齐后端 attention.json，§5.5；不设日打扰配额）。 */
export interface ButlerSettings {
  kill_switch: boolean;
  quiet_hours: ButlerQuietHours | null;
  /** 成本预算（A3-2）。 */
  budget: ButlerBudget;
  /** 当日消耗（只读，PUT 不接受写入）。 */
  spend: ButlerSpend;
  /** 一次性授权（A3-3，null = 关闭）。 */
  auto_proposal: ButlerAutoProposal | null;
}

/** 对话消息类型（IM 式，缺省 text；file/image/video 的 content 为本地路径）。 */
export type ButlerMessageKind = "text" | "file" | "image" | "video";

/**
 * 管家对话日志条目（表达与执行分离）：对话日志只存双方发言——用户发送的
 * 消息与管家经 send_message_to_user 发出的消息（kind 决定形态：text 文本 /
 * file 文件卡片 / image 图片预览 / video 视频播放器）；agent loop 循环消息
 * 独立存于会话 transcript，对用户不可见（对话窗唯一消息源 = GET
 * /v1/butler/conversation）。
 */
export interface ButlerConversationEntry {
  id: string;
  /** 发言方：user | butler。 */
  role: "user" | "butler";
  /** 消息类型（缺省 text，兼容旧日志行）。 */
  kind?: ButlerMessageKind;
  /** 内容（text=正文；file/image/video=本地文件绝对路径）。 */
  content: string;
  /** 注意力级别 L1-L4（仅 butler）。 */
  level?: string;
  /** 关联 worker 会话 id（仅 butler）。 */
  session_id?: string;
  ts: string;
}
