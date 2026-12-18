/**
 * butler 总管家 API（§5.5 / §5.10）：注意力设置 + 通知信箱投影 + 对话日志。
 */

import { api } from "./client";
import type {
  ButlerAutoProposal,
  ButlerBudget,
  ButlerConversationEntry,
  ButlerSettings,
} from "../types/butler";

/** 设置端点返回（设置字段 + 运行状态投影）。 */
export interface ButlerSettingsDto extends ButlerSettings {
  morning_pool: string[];
}

/** 设置更新载荷（字段均可选；`spend`/`morning_pool` 只读不接受写入）。 */
export interface ButlerSettingsPatch {
  kill_switch?: boolean;
  quiet_hours?: { start: string; end: string } | null;
  /** 整体替换（缺省字段取后端缺省档）。 */
  budget?: ButlerBudget;
  /** `null` = 显式关闭并清空。 */
  auto_proposal?: ButlerAutoProposal | null;
}

/** 对话日志端点返回（时间正序尾部窗口 + 是否有更早条目 + 全日志损坏行数）。 */
export interface ButlerConversationDto {
  entries: ButlerConversationEntry[];
  has_more: boolean;
  /** 日志中损坏被跳过的行数（>0 时历史区顶部展示一次性提示；UX 评审 P2-4）。 */
  corrupted?: number;
}

/** 聊天记录检索端点返回（时间正序最近命中 + 命中总数）。 */
export interface ButlerConversationSearchDto {
  entries: ButlerConversationEntry[];
  total: number;
}

/** 信箱历史条目（后端 notices.jsonl 落盘形态，跨重启回看）。 */
export interface ButlerNoticeEntry {
  id: string;
  level: string;
  title: string;
  body: string;
  session_id?: string | null;
  ts: string;
}

/** 信箱历史端点返回（时间正序尾部窗口）。 */
export interface ButlerNoticesDto {
  entries: ButlerNoticeEntry[];
  has_more: boolean;
}

/** worker 台账状态（对齐后端 WorkerStatus，PascalCase 序列化）。 */
export type ButlerWorkerStatus = "Provisioning" | "Queued" | "Running" | "Failed" | "Settled";

/** 台账 worker 条目（`/v1/butler/roster` 投影；运行时真值以 /v1/sessions/running 为准）。 */
export interface ButlerWorker {
  session_id: string;
  /** 管家给这个 worker 的一句话任务摘要。 */
  title: string;
  workspace: string;
  status: ButlerWorkerStatus;
  approval_policy: "auto" | "escalate";
  /** 派发时间（毫秒字符串）。 */
  created_at: string;
  settled_at?: string | null;
  /** 结算后管家写入的结果摘要。 */
  digest?: string | null;
  fail_reason?: string | null;
  agent_type?: string | null;
  fail_count?: number;
  initiative?: string | null;
}

/** L4 升级队列条目（待用户裁决）。 */
export interface ButlerEscalation {
  id: string;
  session_id: string;
  reason_code: string;
  summary: string;
  created_at: string;
  resolved?: boolean;
  nudged_count?: number;
}

/** 台账投影端点返回（工作台数据源）。 */
export interface ButlerRosterDto {
  revision: number;
  workers: ButlerWorker[];
  escalations: ButlerEscalation[];
}

/** 用户发言附件（已由 /v1/uploads 落盘，随消息提交给总管家读取分析）。 */
export interface ButlerAttachmentInput {
  name: string;
  path: string;
  type: string;
}

/** 组队卡片操作载荷（镜像 Rust `CardActionBody`；可选字段缺省 = 不变）。
 *  update_member/remove_member 操作成员卡，update_team/cancel_team/confirm_start
 *  操作团队卡；服务端按 entry 的 kind 校验操作与卡片类型匹配。 */
export interface ButlerCardActionInput {
  entry_id: string;
  action: "update_member" | "remove_member" | "update_team" | "cancel_team" | "confirm_start";
  name?: string;
  role?: string;
  /** 空串 = 清除背景说明。 */
  background?: string;
  /** 空串 = 清除指定模型（回到跟随默认）。 */
  model?: string;
  topic?: string;
  mode?: string;
  coord_mode?: string;
  workdir_mode?: string;
  max_turns?: number;
}

/** 卡片操作端点返回（HTTP 200；confirm_start 建团失败为 ok:false + error）。 */
export interface ButlerCardActionResult {
  ok: boolean;
  /** 操作后的最新条目（服务端权威；同 id 广播也会推送）。 */
  entry?: ButlerConversationEntry;
  /** confirm_start 成功时回填的团队 id。 */
  team_id?: string;
  /** confirm_start 建团失败原因。 */
  error?: string;
  /** confirm_start 建团成功但启动失败时携带启动错误（团队保留可手动启动）。 */
  start_error?: string | null;
}

export const butlerApi = {
  settings: () => api.get<ButlerSettingsDto>("/v1/butler/settings"),

  /** 手动重试 butler 装配（失败不抛异常：`ok:false` + `error` 原因由状态条展示）。 */
  activate: () => api.post<{ ok: boolean; error?: string }>("/v1/butler/activate", {}),

  /** 更新设置（字段均可选，仅传需要覆盖的字段）。 */
  updateSettings: (patch: ButlerSettingsPatch) =>
    api.put<ButlerSettingsDto>("/v1/butler/settings", patch),

  /** 对话日志尾部窗口（表达与执行分离——只含双方发言）：offset=从末尾往前
   *  跳过的已见条数（「加载更早消息」游标），limit=窗口大小。 */
  conversation: (offset = 0, limit = 200) =>
    api.get<ButlerConversationDto>(`/v1/butler/conversation?offset=${offset}&limit=${limit}`),

  /** 增量对账：返回 `ts > sinceTs` 的全部条目（上限 500）。断连重连后补齐缺口，
   *  不受尾部窗口条数限制。 */
  conversationSince: (sinceTs: string, limit = 500) =>
    api.get<ButlerConversationDto>(
      `/v1/butler/conversation?since_ts=${encodeURIComponent(sinceTs)}&limit=${limit}`,
    ),

  /** 聊天记录关键词检索（大小写不敏感子串匹配，时间正序最近命中）。 */
  searchConversation: (q: string, limit = 100) =>
    api.get<ButlerConversationSearchDto>(
      `/v1/butler/conversation/search?q=${encodeURIComponent(q)}&limit=${limit}`,
    ),

  /** 信箱历史尾部窗口（落盘的系统通报，时间正序；offset/limit 语义同对话日志）。 */
  notices: (offset = 0, limit = 200) =>
    api.get<ButlerNoticesDto>(`/v1/butler/notices?offset=${offset}&limit=${limit}`),

  /** 台账投影（管家工作台）：worker 指针/摘要 + L4 升级队列；只读。 */
  roster: () => api.get<ButlerRosterDto>("/v1/butler/roster"),

  /** 用户发言：落对话日志（正文 + 每个附件各一条 IM 形态条目）+ 转发总管家
   *  agent loop；响应回带落盘条目列表。 */
  sendToConversation: (content: string, attachments: ButlerAttachmentInput[] = []) =>
    api.post<{ entries: ButlerConversationEntry[] }>("/v1/butler/conversation", {
      content,
      attachments,
    }),

  /** 组队卡片操作（编辑/移除成员卡、编辑/取消团队卡、确认建队）：更新落盘
   *  条目并广播；操作与卡片类型不匹配返回 HTTP 400（客户端抛异常）。 */
  cardAction: (input: ButlerCardActionInput) =>
    api.put<ButlerCardActionResult>("/v1/butler/conversation/card", input),
};
