export type MessageRole = "user" | "assistant" | "system" | "tool" | "notice";

import type { MentionData } from "../utils/mentionConstants";
import type { ContextEntry } from "./engine";
import type { ReasoningEffort } from "./models";

export interface Message {
  id: string;
  role: MessageRole;
  content: string;
  timestamp: string;
  sessionId?: string;
  model?: string;
  /** 流式渲染中（assistant_delta 未结束时为 true） */
  pending?: boolean;
  /** 工具消息的工具名 */
  toolName?: string;
  /** 工具调用 id（tool_call_start / tool_start / tool_end 按 call_id 精确配对；旧事件流缺失） */
  toolCallId?: string;
  /** 工具调用参数（tool_start 事件透传，用于人性化展示） */
  toolArgs?: Record<string, unknown>;
  /** 流式生成中的工具参数（tool_call_delta 按 call_id 累积还原参数流；tool_start 到达即清除，live-only） */
  streamingArgs?: string;
  /** 工具状态：running / success / error */
  toolStatus?: string;
  /** 错误行可重试标记（notice kind=error 的 tool 行携带；按钮可见性另由末轮 + 空闲态门控） */
  retriable?: boolean;
  /** 重新生成分支版本元数据（由历史回读 branch meta 携带，后端按血缘分叉计算）。index 1 起，1 = 最初版本 */
  branch?: { index: number; count: number; root: string };
  /** 工具结束原因 */
  toolReason?: string;
  /** AI 审核标记（Auto 档 Critical 调用，approval_auto_reviewed 按 call_id 回填；
   *  live-only 随行展示「AI审核」小标记，reason 供悬停提示，不持久化） */
  aiReviewed?: { decision: "approve" | "deny"; reason?: string };
  /** 思考过程（reasoning_delta 累积） */
  thinking?: string;
  /** 团队成员轮次编号（按「成员 × 轮次」分组独立时间轴） */
  teamTurn?: number;
  /** goal 自动续跑轮次号（user 消息携带 → 渲染「继续目标」卡片而非普通气泡） */
  goalRound?: number;
  /** AskUserQuestion 工具消息的提问/回答内容 */
  question?: { message: string; answer?: string; cancelled?: boolean };
  /** 子智能体消息（subagent_started / subagent_progress / subagent_done） */
  subagent?: {
    label: string;
    /** 子智能体唯一标识（sidechain session_id） */
    agent_id?: string;
    result?: string;
    /** 实时进度（subagent_progress 累积，按 agent_id 匹配） */
    progress?: SubagentProgress;
    /** 子智能体完整消息流（历史重载反查 sidechain transcript）：与主会话同构的 Message[] */
    history?: Message[];
  };
  /** 工作流 run 引用（触发工具/用户指令携带，时间线内嵌 WorkflowBranch） */
  workflow?: { run_id: string; name?: string };
  /** 发送者显示名（智能体团队等群聊场景，覆盖默认助手名） */
  sender?: string;
  /** 本回合应答智能体显示名（仅 user 消息携带，后端落盘时定格；历史回读按轮还原身份） */
  agentName?: string;
  /** 系统通知（上下文压缩等），对齐 openworker 的 `notice` item */
  notice?: {
    kind?: string;
    text: string;
    /** 压缩 token 变化（kind=compacted 时携带，对齐 openclaw CompactResult.tokensBefore/After）；
     *  count = 折叠消息条数（对齐 dsh「已压缩 N 条历史记录」，旧数据缺省） */
    compact?: { pre: number; post: number; count?: number };
    /** 工具结果裁剪累计（kind=tool_pruned 携带，live-only）：连续微压缩合并单行滚动更新 */
    prune?: { count: number; tokens: number };
    /** 压缩来源（kind=compact_running 携带，live-only）：区分用户手动 /compact 与
     *  引擎自动压缩，决定是否呈现为命令气泡。缺省按 auto 处理。 */
    compactSource?: "manual" | "auto";
  };
  /** 模型请求重试行数据（notice.kind 为 provider_retrying / provider_retrying_done 时携带，live-only） */
  retry?: { attempt: number; max_retries: number; delay_ms: number; reason: string };
  /** turn 上下文注入清单（notice.kind === "turn_context" 时携带，live-only 不落盘） */
  turnContext?: ContextEntry[];
  /** 消息携带的附件（用户上传 / 工具产出） */
  attachments?: Attachment[];
  /** 工具结果携带的图片（data URL，后端结构化落盘 ToolResult.images；历史回读渲染缩略块） */
  images?: string[];
  /** turn 内插话（steer）状态：queued = 已入队待注入（收到 input_injected 转正） */
  steerState?: "queued";
  /** 插话队列项 id（steerState === "queued" 时携带，用于取消/编辑/提升） */
  steerItemId?: string;
  /** 排队通道（steerState === "queued" 时携带；缺省 = steer 插话）：
   * `steer` = 下一轮模型调用前注入 / `queue` = run 结束后消费续跑。 */
  steerChannel?: "steer" | "queue";
  /** 本步真实用量（step_end 事件回填到该步的 assistant 消息；live-only，历史回读缺省）。
   *  轨迹视图据此展示真实 token 与耗时，替代按消息时间戳推算。 */
  stepUsage?: {
    input_tokens: number;
    output_tokens: number;
    cached_tokens: number;
    cost_usd: number;
  };
  /** 本步完成时刻（step_end 到达时间，ISO 8601；live-only）。 */
  completedAt?: string;
  /** 本步所属请求边界（step_end 的 turn/step；live-only）。
   *  轨迹视图据此为每个 LLM 调用生成一个请求圆点，而非每轮固定 1 个。 */
  stepIndex?: { turn: number; step: number };
}

/** 子智能体实时进度（镜像 ava_agents::SubAgentProgress）。 */
export interface SubagentProgress {
  agent_id: string;
  agent_type: string;
  thought: string;
  last_tool?: string | null;
  tool_count: number;
  tokens: number;
}

export interface Attachment {
  id: string;
  name: string;
  path?: string;
  type: string;
  /** MIME 类型（image/* / video/* / audio/* 等），优先于 type 判定媒体类别 */
  mimeType?: string;
  /** 展示用 URL（data URL 或静态文件 URL） */
  url?: string;
  /** 文件大小（字节） */
  size?: number;
}

/** TodoWrite 清单项状态（镜像 ava_toolkit::TodoStatus）。 */
export type TodoStatus = "pending" | "in_progress" | "completed";

/** TodoWrite 清单项（镜像 ava_toolkit::TodoItem）。
 *  `id` 由后端分配（同 content 沿用旧 id），消息流折叠边界按 todo id 定位。 */
export interface TodoItem {
  id?: string;
  content: string;
  activeForm?: string;
  status: TodoStatus;
}

export interface SendMessageOptions {
  attachments?: Attachment[];
  /** 指定发送消息使用的模型（可选） */
  model?: string;
  /** @提及 / #技能 列表（随消息提交，后端据此注入委派/提示规则） */
  mentions?: MentionData[];
  /** 会话级思考强度覆盖（对话输入区档位，对齐 dsh）：缺省 = 跟随模型 caps 配置。 */
  reasoningEffort?: ReasoningEffort;
  /** 提交模式（对齐 dsh durable inbox）：`steer` 插话（缺省）/ `queue` 排队。
   * 排队模式在回合进行中允许附件/@提及/指令随消息入队（后端以完整消息本体 admit）。 */
  mode?: "steer" | "queue";
  /** 强推发送（QueueDock 插话发送场景）：忙碌时后端取消当前回合，本输入暂存
   * 待 run 收尾后立即拉起新回合消费（响应 forced=true）；空闲时等同普通发送。
   * 单次请求替代旧「interrupt + send」两步组合，消除收尾与入队的竞态。 */
  force?: boolean;
}
