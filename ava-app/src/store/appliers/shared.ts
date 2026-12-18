// 聊天事件投影的共享类型与工具：chatEventApplier 与 appliers/ 各子模块共用。
// 仅放跨事件族复用的小工具；单一事件族的逻辑留在对应子模块内。

import { Message, TodoItem } from "../../types/chat";
import { ContextUsage, EngineEvent, TokenUsage } from "../../types/engine";
import type { TurnDeliverables } from "../../types/deliverables";

/** 模块级单调自增 id：并行工具/同毫秒事件用 Date.now() 会产生相同 key（R#15 碰撞）。 */
let idCounter = 0;
export function nextId(prefix: string): string {
  return `${prefix}-${++idCounter}`;
}

/** 从后往前线性查找（lib 目标低于 es2023，无 Array.prototype.findLastIndex）。 */
export function findLastIndex<T>(arr: T[], pred: (item: T) => boolean): number {
  for (let i = arr.length - 1; i >= 0; i--) {
    if (pred(arr[i])) return i;
  }
  return -1;
}

export interface PendingApproval {
  event: EngineEvent;
}

/** 独立提问弹窗状态（与 pendingApprovals 完全分离）。 */
export interface ActiveQuestion {
  message: string;
  schema: Record<string, unknown>;
  tool_call_id: string;
}

/** 聊天运行时状态（chatStore 与 CanvasChatView 共享）。 */
export interface ChatRuntimeState {
  messages: Message[];
  isLoading: boolean;
  runningSessions: string[];
  pendingApprovals: PendingApproval[];
  activeQuestion: ActiveQuestion | null;
  fileRevision: number;
  /** 当前会话的 TodoWrite 清单（todo_updated 事件驱动）。 */
  todos: TodoItem[];
  /** 上下文占用快照（usage_updated / run_end / projection_baseline / projection_delta 下发，输入区 pill 展示）。 */
  contextUsage: ContextUsage | null;
  /** 本会话累计用量（step_end 逐桶累加，live-only）：输入区缓存命中 chip 的会话口径来源。
   *  历史回读不产生 step_end，故无累计值 → chip 整块隐藏（ADR-016 D8）。 */
  sessionUsage: TokenUsage | null;
  /** 投影水位（Phase 3）：已应用的最后一个 context_usage delta 的 as_of_seq
   *  （baseline 整体归位）。此后仅接受水位更大的 projection_delta——订阅先于
   *  快照读取的缓冲窗口内，陈旧 delta 按水位丢弃防回退。turn_stats 键暂无
   *  前端消费方（goal 浮层走 goal_updated），若未来接入须拆分 per-key 水位。 */
  projectionSeq: number;
  /** 压缩进行中（compaction_start → compaction_end bracket 闭环；turn_end 兜底清）。 */
  compacting: boolean;
  /** 压缩来源（compaction_start 记录，compaction_end / turn_end 消费清理）：
   *  compaction_end 无 source 字段，manual 解锁 isLoading 的判定依赖此处。 */
  compactionSource: string | null;
  /** 一轮交付登记（turn_uuid → presented 坐标，deliverables_presented
   *  事件驱动；live-only：log-only 语义，历史回读由前端重放推导兜底）。 */
  turnDeliverables: Record<string, TurnDeliverables>;
  /** 一轮改动文件登记（turn_uuid → summary seq，workspace_changes 事件驱动；
   *  与交付登记分离避免两类轮尾卡片血缘互相污染；live-only：server 重启 /
   *  容量淘汰后拉摘要 404 → 卡片过期占位，不重试）。 */
  changesByTurn: Record<string, number>;
}

export interface ChatRuntimeCtx {
  /** 当前事件流所属会话 id（写入消息 sessionId）。 */
  sessionId: string;
  /** 分页窗口游标（= store 层 oldestLoadedId，仅主对话分页路径设置）：messages_state
   *  快照按游标做窗口化合并——游标之前的已加载更旧历史保留，游标起以快照为权威
   *  （对标 dsh 尾页窗口快照语义）。未设置（Canvas 内嵌聊天全量路径）→ 保持整体
   *  替换语义不变。 */
  windowCursor?: string | null;
}

/** 事件折叠产生的副作用标记，由调用方在 setState 之外执行。 */
export interface ChatRuntimeEffects {
  /** Agent 变更了工作区文件，应刷新 Canvas 文件树。 */
  fileChanged: boolean;
  /** 会话可能已更新，应刷新会话列表。 */
  refreshSessions: boolean;
  /** goal 状态已变更（后端广播 goal_updated），应刷新 goalStore。 */
  goalChanged: boolean;
}

/** 流式 assistant 消息：末条为 pending 则就地追加，否则新建一条。
 *  注意：工具调用之间产生的 reasoning_delta 会创建独立的"思考中"assistant 消息（因末条为 tool），
 *  这些中间思考块由 groupTurns 在渲染层合并到最终回答上，避免出现多个"思考过程"气泡。 */
export function upsertAssistant(
  messages: Message[],
  patch: (m: Message) => Message,
  create: () => Message,
): Message[] {
  const next = [...messages];
  const last = next[next.length - 1];
  if (last && last.role === "assistant" && last.pending) {
    next[next.length - 1] = patch(last);
  } else {
    next.push(create());
  }
  return next;
}

/** 从后往前更新首个匹配条件的消息（工具/子智能体运行态定位）。 */
export function updateMessage(
  messages: Message[],
  predicate: (m: Message) => boolean,
  patch: (m: Message) => Message,
): Message[] {
  const next = [...messages];
  for (let i = next.length - 1; i >= 0; i--) {
    if (predicate(next[i])) {
      next[i] = patch(next[i]);
      break;
    }
  }
  return next;
}

/** notice (kind, text) → Message：live 事件折叠与历史回读（chatStore.toMessage）共用，
 *  保证错误行 / 系统通知两条路径产物同构。error → 可重试 tool 错误行（retriable）；
 *  其余 → notice 消息（渲染层按 kind 分流：压缩运行卡片 / 分隔线、通用分隔线）。 */
export function noticeToMessage(
  kind: string | undefined,
  text: string,
  sessionId: string,
  overrides?: { id?: string; timestamp?: string },
): Message {
  if (kind === "error") {
    return {
      id: overrides?.id ?? nextId("err"),
      role: "tool",
      content: `发生错误：${text}`,
      timestamp: overrides?.timestamp ?? new Date().toISOString(),
      sessionId,
      toolStatus: "error",
      retriable: true,
    };
  }
  return {
    id: overrides?.id ?? nextId("notice"),
    role: "notice",
    content: text,
    timestamp: overrides?.timestamp ?? new Date().toISOString(),
    sessionId,
    notice: { kind, text },
  };
}

/** 压缩运行卡片固定文案（未转正卡片的识别锚点：转正后 content 切换为终态文案）。 */
export const COMPACT_RUNNING_TEXT = "历史对话压缩中";

/** 自动压缩（非用户命令）提示文案：与手动 compact 命令气泡区分，避免误读为用户发送了 /compact。 */
export const COMPACT_AUTO_TEXT = "正在自动压缩历史对话";

/** 压缩运行卡片消息构造：压缩过程指示由 compaction_start
 *  bracket 事件单一驱动（live-only），WS 断线窗口错过即丢；重连 / 刷新恢复路径
 *  经此补插，与事件流渲染同构（chatStore 与 CanvasChatView 共用）。
 *  source 区分自动 / 手动压缩：自动压缩不呈现为用户命令（无 ⚡compact pill，
 *  仅一条系统提示）；手动压缩的命令 pill 由 user `/compact` 消息自身承载，
 *  卡片不再重复渲染，仅保留「我将开始压缩…」应答与状态分隔线。 */
export function compactRunningCard(sid: string, source?: string | null): Message {
  const manual = source === "manual";
  const text = manual ? COMPACT_RUNNING_TEXT : COMPACT_AUTO_TEXT;
  return {
    id: nextId("compact"),
    role: "notice",
    content: text,
    timestamp: new Date().toISOString(),
    sessionId: sid,
    notice: { kind: "compact_running", text, compactSource: manual ? "manual" : "auto" },
  };
}

/** 压缩成功分隔线的固定文案（compaction_summary 直带与 end 零缩减兜底共用同一常量）。 */
export const COMPACTED_TEXT = "历史对话已压缩";

/** 就地更新压缩过程标识的终态（compacted / compact_failed / compaction_cancelled）：
 *  手动压缩卡片（compact_running）保持 kind 稳定仅更新状态文案；
 *  纯分隔线（compacting）切换 kind；无 in-flight 标识时兜底追加一条分隔线。
 *  overrides.id（R4 uuid 对键）：compaction_summary 直带的落盘 compacted notice
 *  uuid 贯通到转正 / 追加产物，与重读投影（toMessage 以落盘 id 为 message id）同 id，
 *  message_upserted 双到达经 id 命中收敛，不产生重复分隔线。 */
export function upsertCompactDivider(
  messages: Message[],
  kind: "compacted" | "compact_failed" | "compaction_cancelled",
  text: string,
  sessionId: string,
  tokens?: { pre: number; post: number; count?: number },
  overrides?: { id?: string },
): Message[] {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.role === "notice" && (m.notice?.kind === "compacting" || m.notice?.kind === "compact_running")) {
      const running = m.notice.kind === "compact_running";
      const next = [...messages];
      next[i] = {
        ...m,
        id: overrides?.id ?? m.id,
        content: text,
        // 保留 compactSource：卡片 kind 保持 compact_running，转正后仍需按来源
        // 区分终态呈现（手动保留应答行，自动仅留分隔线）。
        notice: {
          kind: running ? "compact_running" : kind,
          text,
          compact: tokens,
          compactSource: m.notice.compactSource,
        },
      };
      return next;
    }
  }
  return [
    ...messages,
    {
      id: overrides?.id ?? nextId("notice"),
      role: "notice" as const,
      content: text,
      timestamp: new Date().toISOString(),
      sessionId,
      notice: { kind, text, compact: tokens },
    },
  ];
}

/** 打开中的模型请求重试行（notice.kind，随 provider_retrying 事件就地更新）。 */
export const RETRY_ROW_OPEN = "provider_retrying";
/** 收敛后的重试行（终态文案「已自动重试 N 次」）。 */
export const RETRY_ROW_DONE = "provider_retrying_done";

/** 触发重试行收敛的事件：模型恢复输出或回合推进/失败收尾时，
 *  打开中的「正在重试」行转为终态（重试发生了 N 次是客观事实，表述保持中性）。 */
export const RETRY_FINALIZING_EVENTS = new Set([
  "assistant_delta",
  "reasoning_delta",
  "assistant_message",
  "tool_start",
  "turn_end",
  "run_end",
]);

/** 就地把打开中的重试行收敛为终态（无打开行时原样返回，保持引用稳定）。 */
export function closeOpenRetries(messages: Message[]): Message[] {
  let changed = false;
  const next = messages.map((m) => {
    if (m.role === "notice" && m.notice?.kind === RETRY_ROW_OPEN && m.retry) {
      changed = true;
      return {
        ...m,
        notice: { kind: RETRY_ROW_DONE, text: `已自动重试 ${m.retry.attempt} 次` },
      };
    }
    return m;
  });
  return changed ? next : messages;
}

/** WorkflowRun 工具结果 JSON → { run_id, name }（解析失败 / 无 run_id 返回 undefined）。
 *  事件折叠与历史回读（chatStore.toMessage）共用，保证 live 与 reload 行为一致。 */
export function parseWorkflowRun(result: string | null | undefined): Message["workflow"] {
  if (!result) return undefined;
  try {
    const parsed = JSON.parse(result) as { run_id?: string; name?: string };
    return parsed.run_id ? { run_id: parsed.run_id, name: parsed.name } : undefined;
  } catch {
    return undefined;
  }
}

/** SpawnAgent / DelegateToExpert 工具结果 JSON → output 正文（与后端
 *  ava-server parse_subagent_result 同源：顶层 {output, agentId} 或
 *  results[0]，并剥离 “[result of X]” 尾部标记块）。解析失败按原文返回，
 *  保证 live 分支与 reload 后展示一致。 */
export function parseSubagentResultOutput(result: string | null | undefined): string {
  if (!result) return "";
  const jsonPart = (result.split("[result of ")[0] ?? "").trim();
  try {
    const parsed = JSON.parse(jsonPart) as { output?: unknown; results?: Array<{ output?: unknown }> };
    const first = Array.isArray(parsed.results) ? parsed.results[0] : parsed;
    if (first && typeof first.output === "string") return first.output;
  } catch {
    // 非 JSON（纯文本结果）按原文展示
  }
  return jsonPart || result;
}

/** SpawnAgent / DelegateToExpert 工具结果 JSON → agentId（与后端
 *  ava-server parse_subagent_result 同源：顶层 {output, agentId}）。
 *  tool_end 时回填分支 subagent.agent_id，使并发多子代理的
 *  progress/done 事件能按 agent_id 精确归位。 */
export function parseSubagentAgentId(result: string | null | undefined): string | undefined {
  if (!result) return undefined;
  const jsonPart = (result.split("[result of ")[0] ?? "").trim();
  try {
    const parsed = JSON.parse(jsonPart) as { agentId?: unknown; results?: Array<{ agentId?: unknown }> };
    const first = Array.isArray(parsed.results) ? parsed.results[0] : parsed;
    if (first && typeof first.agentId === "string" && first.agentId) return first.agentId;
  } catch {
    // 非 JSON（纯文本结果）无 agentId
  }
  return undefined;
}
