// 聊天事件应用逻辑（纯函数 reducer）：把引擎事件流折叠成聊天运行时状态。
// 由全局 chatStore 与 CanvasChatView（每个 chat 标签自包含）共享，保证两处行为一致，
// 避免在「主对话」与「画布内嵌聊天」之间重复实现同一套流式/工具/审批/提问逻辑。

import { Message, TodoItem } from "../types/chat";
import { ContextUsage, EngineEvent, ApprovalReply } from "../types/engine";
import type { TurnDeliverables } from "../types/deliverables";
import type { MessageDto } from "../api/sessions";
import { FILE_MUTATING_TOOLS, SUBAGENT_TOOLS, humanizeTool } from "../constants/toolNames";
import { messageQuestion } from "../utils/questionResult";
import { todoSummary } from "../utils/todoDisplay";
import { toMessage, toMessages, isHiddenNoticeKind } from "./messageProjection";

/** 模块级单调自增 id：并行工具/同毫秒事件用 Date.now() 会产生相同 key（R#15 碰撞）。 */
let idCounter = 0;
export function nextId(prefix: string): string {
  return `${prefix}-${++idCounter}`;
}

/** 从后往前线性查找（lib 目标低于 es2023，无 Array.prototype.findLastIndex）。 */
function findLastIndex<T>(arr: T[], pred: (item: T) => boolean): number {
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

/** 按回填内容精确收卡（乐观本地收口）：只关本次提交对应的卡——审批按
 *  tool_call_id、计划按 plan 文本匹配；无键可匹配的旧形态回填保守全收。
 *  WS `approval_resolved` 事件为权威收口信号，本地移除消除事件往返延迟。 */
export function resolveApprovalCards(
  state: ChatRuntimeState,
  reply: ApprovalReply,
): ChatRuntimeState {
  const matchesReply = (ev: EngineEvent): boolean => {
    if (reply.plan !== undefined) {
      return ev.type === "plan_proposed" && ev.plan === reply.plan;
    }
    if (reply.tool_call_id) {
      return ev.type === "permission_required" && ev.request.tool_call_id === reply.tool_call_id;
    }
    return true;
  };
  return {
    ...state,
    // 终态不留痕：命中卡片直接移除（结果由工具执行行/失败行体现）。
    pendingApprovals: state.pendingApprovals.filter((p) => !matchesReply(p.event)),
  };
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
function upsertAssistant(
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
function updateMessage(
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
const COMPACTED_TEXT = "历史对话已压缩";

/** 就地更新压缩过程标识的终态（compacted / compact_failed / compaction_cancelled）：
 *  手动压缩卡片（compact_running）保持 kind 稳定仅更新状态文案；
 *  纯分隔线（compacting）切换 kind；无 in-flight 标识时兜底追加一条分隔线。
 *  overrides.id（R4 uuid 对键）：compaction_summary 直带的落盘 compacted notice
 *  uuid 贯通到转正 / 追加产物，与重读投影（toMessage 以落盘 id 为 message id）同 id，
 *  message_upserted 双到达经 id 命中收敛，不产生重复分隔线。 */
export function upsertCompactDivider(
  messages: Message[],
  kind: "compacted" | "compact_failed" | "compaction_failed" | "compaction_cancelled",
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

/** 从事件推导需要触发的副作用（纯函数，供调用方在 setState 之外执行）。 */
export function chatEventEffects(event: EngineEvent): ChatRuntimeEffects {
  switch (event.type) {
    case "tool_end": {
      const fileChanged = !event.is_error && FILE_MUTATING_TOOLS.has(event.name);
      return { fileChanged, refreshSessions: false, goalChanged: false };
    }
    case "run_end":
      // run 终态（单帧收口）兜底刷新文件树与列表，覆盖 bash/PowerShell 等间接操作。
      return { fileChanged: true, refreshSessions: true, goalChanged: false };
    case "workspace_changes":
      // 本轮改动汇总到达（turn 级确认信号）：确定性刷新文件树。与 tool_end
      // 白名单 / run_end 兜底并存；白名单外的间接写由本信号补齐。
      return { fileChanged: true, refreshSessions: false, goalChanged: false };
    case "notice":
      // 后端广播的 goal 状态变更（kind=goal_updated）→ 刷新 goalStore。
      return { fileChanged: false, refreshSessions: false, goalChanged: event.kind === "goal_updated" };
    default:
      return { fileChanged: false, refreshSessions: false, goalChanged: false };
  }
}

/** 打开中的模型请求重试行（notice.kind，随 provider_retrying 事件就地更新）。 */
const RETRY_ROW_OPEN = "provider_retrying";
/** 收敛后的重试行（终态文案「已自动重试 N 次」）。 */
const RETRY_ROW_DONE = "provider_retrying_done";

/** 触发重试行收敛的事件：模型恢复输出或回合推进/失败收尾时，
 *  打开中的「正在重试」行转为终态（重试发生了 N 次是客观事实，表述保持中性）。 */
const RETRY_FINALIZING_EVENTS = new Set([
  "assistant_delta",
  "reasoning_delta",
  "assistant_message",
  "tool_start",
  "turn_end",
  "run_end",
]);

/** 就地把打开中的重试行收敛为终态（无打开行时原样返回，保持引用稳定）。 */
function closeOpenRetries(messages: Message[]): Message[] {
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

/** 服务端未决审批/提问事件（GET /v1/sessions/{id}/approvals）→ 运行态回填：
 *  permission_required / plan_proposed / directory_requested → pendingApprovals；
 *  question_requested → activeQuestion，并补建内联 AskUserQuestion 工具消息
 *  （与 live 折叠产物同构，回答回填才有落点）。供刷新/切会话恢复，
 *  chatStore 与 CanvasChatView 共用；引擎重启后未决表为空，返回空值即自然一致。 */
export function hydratePendingRequests(
  events: EngineEvent[],
  sessionId: string,
): {
  pendingApprovals: PendingApproval[];
  activeQuestion: ActiveQuestion | null;
  questionMessage: Message | null;
} {
  const pendingApprovals: PendingApproval[] = [];
  let activeQuestion: ActiveQuestion | null = null;
  let questionMessage: Message | null = null;
  for (const event of events) {
    if (
      event.type === "permission_required" ||
      event.type === "plan_proposed" ||
      event.type === "directory_requested"
    ) {
      pendingApprovals.push({ event });
    } else if (event.type === "question_requested" && activeQuestion === null) {
      activeQuestion = { message: event.message, schema: event.schema, tool_call_id: event.tool_call_id };
      questionMessage = {
        id: nextId("q"),
        role: "tool",
        content: "提问中…",
        timestamp: new Date().toISOString(),
        sessionId,
        // tool_call_id 贯通（行归 tool call）：tool_end / 投影合并按其精确
        // 配对收尾该行，无需回退工具名。
        toolCallId: event.tool_call_id,
        toolName: "AskUserQuestion",
        toolStatus: "running",
        question: { message: event.message },
      };
    }
  }
  return { pendingApprovals, activeQuestion, questionMessage };
}

export function reduceChatEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState {
  // 模型恢复输出 / 回合推进 / 失败收尾 → 收敛打开中的重试行（「正在重试」→「已自动重试 N 次」）。
  const state = RETRY_FINALIZING_EVENTS.has(event.type)
    ? { ...prev, messages: closeOpenRetries(prev.messages) }
    : prev;
  return applyChatEvent(state, event, ctx);
}

/** 投影消息合并（单一投影的 live 侧）：MessageDto → Message 后按序落位。
 *
 * 匹配优先级（首个命中即替换，保持既有位置维护时序）：
 * 1. id 精确命中（重连重放 / 快照窗口重叠的幂等路径）；
 * 2. user 行内容命中 → 乐观气泡就地转正（id 回填 uuid，与 turn_start 语义一致）；
 * 3. tool 运行行按 call_id（缺省回退工具名）命中 → 运行行收尾；
 * 4. assistant pending 流式行（delta 折叠产物）→ 就地定稿；
 * 5. 无命中 → 追加。 */
function mergeProjectedMessage(
  prev: ChatRuntimeState,
  dto: MessageDto,
  sessionId: string,
): ChatRuntimeState {
  // 不可见审计 notice 统一经 isHiddenNoticeKind 单点清单过滤（session_start /
  // mode_changed / 队列 journal / 审批审计 / new_context / 观测面），与 reload
  // （toMessages）同构——单一投影 live 侧不得比整表回读多渲染任何审计记录。
  if (dto.role === "notice" && isHiddenNoticeKind(dto.notice?.kind)) {
    return prev;
  }
  const incoming = toMessage(dto);
  const messages = prev.messages;
  const byId = messages.findIndex((m) => m.id === incoming.id);
  if (byId >= 0) {
    return { ...prev, messages: messages.map((m, i) => (i === byId ? incoming : m)) };
  }
  if (incoming.role === "user") {
    // 从后往前：重发同文（用户重发同一句）场景下乐观气泡在末尾，首扫会误中历史同文行
    //（同文历史行在前）。
    const byContent = findLastIndex(messages, (m) =>
      m.role === "user" &&
      m.sessionId === sessionId &&
      m.content === incoming.content &&
      m.steerState === undefined,
    );
    if (byContent >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === byContent ? incoming : m)) };
    }
  }
  if (incoming.role === "tool" && incoming.toolStatus !== "running") {
    const runningIdx = findLastIndex(messages, (m) =>
      m.role === "tool" &&
      m.toolStatus === "running" &&
      m.sessionId === sessionId &&
      // 双方 call_id 齐备 → 精确配对（并行同名调用）；任一侧缺失（如提问卡
      // 无 call_id、旧事件流）→ 回退工具名。
      (incoming.toolCallId != null && m.toolCallId != null
        ? m.toolCallId === incoming.toolCallId
        : m.toolName === incoming.toolName),
    );
    if (runningIdx >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === runningIdx ? incoming : m)) };
    }
  }
  if (incoming.role === "assistant") {
    const scratchIdx = findLastIndex(
      messages,
      (m) => m.role === "assistant" && m.pending === true && m.sessionId === sessionId,
    );
    if (scratchIdx >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === scratchIdx ? incoming : m)) };
    }
  }
  return {
    ...prev,
    messages: [...messages, incoming],
  };
}

function applyChatEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState {
  const { sessionId } = ctx;

  switch (event.type) {
    case "turn_start": {
      // 追加用户消息。桌面端 sendMessage 已手动 push，此处去重避免重复；
      // 渠道消息（后端 sessions.send 注入）前端未 push，靠这里补上 user 消息，
      // 否则 groupTurns 因缺 user 消息会把新一轮 assistant 合并进上一轮。
      // goal 自动续跑的新一轮 input 为空字符串，不应追加空白 user 气泡。
      // 去重命中本地 queued 气泡 = 服务端把它当作新回合输入（而非插话注入，前后端
      // busy 判定失同步）：就地转正，避免 pending bar 永久悬挂。
      // R4 血缘对键（RFC A-7 §5 阶段 1）：事件 uuid = user 条目 uuid（R2 同源），
      // 同 id 消息已存在（WS 重连重放 / 刷新恢复窗口）→ 不重复追加；本地乐观
      // 气泡命中内容去重时就地回填 uuid（React key 与 REST 历史回读 id 对齐）；
      // 新追加消息直接以 uuid 为 id。旧边车事件无 uuid → 回退内容去重 + nextId。
      const last = prev.messages[prev.messages.length - 1];
      const alreadyShown =
        last?.role === "user" && last.content === event.input && last.sessionId === sessionId;
      const uuidShown =
        event.uuid != null && prev.messages.some((m) => m.id === event.uuid);
      const shown = alreadyShown || uuidShown;
      const promoted = shown && last.steerState === "queued";
      const reid = (m: Message): Message =>
        event.uuid != null && m.id !== event.uuid ? { ...m, id: event.uuid } : m;
      const messages = promoted
        ? prev.messages.map((m, i) =>
            i === prev.messages.length - 1 ? reid({ ...m, steerState: undefined }) : m,
          )
        : shown
          ? alreadyShown && event.uuid != null
            ? // 内容去重命中的本地乐观气泡回填 uuid（key 与历史条目对齐，刷新后不换 key）。
              prev.messages.map((m, i) => (i === prev.messages.length - 1 ? reid(m) : m))
            : prev.messages
          : event.input === ""
            ? prev.messages
            : [
                ...prev.messages,
                {
                  id: event.uuid ?? nextId("msg"),
                  role: "user" as const,
                  content: event.input,
                  timestamp: new Date().toISOString(),
                  sessionId,
                },
              ];
      return { ...prev, messages, isLoading: true };
    }

    case "input_queued": {
      // 排队消息入队广播（steer 插话 / queue 排队两通道，live-only）。D3 身份统一：
      // 入队 id 服务端生成，send 的 HTTP 响应与广播同 id——本端乐观气泡经响应回填
      // steerItemId，广播按 id 幂等命中即跳过（废除旧的同文本匹配竞态补偿：文本
      // 匹配在重发同文 / 多端同文场景会误绑）。id 未命中 = 其他端 / 渠道端入队
      // （无本地乐观气泡）→ 按服务端 id 补插，转正等 input_injected。
      if (event.id && prev.messages.some((m) => m.steerItemId === event.id)) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("msg"),
            role: "user" as const,
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            steerState: "queued" as const,
            steerItemId: event.id,
          },
        ],
      };
    }

    case "input_injected": {
      // 插话已注入下一轮上下文并落盘。落盘 user item 的投影（message_upserted）
      // 恒先于本事件到达（sink emit_projected 先于 InputInjected 同步发射），且
      // mergeProjectedMessage 按落盘序追加在消息流末尾——即注入时刻的正确位置。
      // queued 气泡停留在入队时刻的位置（busy 中入队会被夹在上一轮中间形态里，
      // reload 后按落盘结构重建才正常）——此处移除 queued 气泡收敛为单行投影，
      // 气泡随之「跳」到注入位置，live 与 reload 同构。
      // 旧后端事件不带 id/uuid 时回退同文本匹配定位 queued 气泡。
      const isQueuedBubble = (m: Message) =>
        event.id
          ? m.steerItemId === event.id
          : m.role === "user" && m.steerState === "queued" && m.content === event.text && m.sessionId === sessionId;
      if (!prev.messages.some(isQueuedBubble)) return prev;
      const messages = prev.messages.filter((m) => !isQueuedBubble(m));
      // 防御：投影未先到达（理论上不发生，见上）时按事件载荷补位，保底不丢消息。
      if (event.uuid && !messages.some((m) => m.id === event.uuid)) {
        messages.push({
          id: event.uuid,
          role: "user",
          content: event.text,
          timestamp: new Date().toISOString(),
          sessionId,
        });
      }
      return { ...prev, messages };
    }

    case "input_queued_cancelled": {
      // 待注入插话被取消（本端操作或其他端同步）：移除对应 queued 气泡。
      return {
        ...prev,
        messages: prev.messages.filter((m) => m.steerItemId !== event.id),
      };
    }

    case "input_queued_updated": {
      // 待注入插话文本被编辑（本端操作或其他端同步）：就地更新气泡内容。
      return {
        ...prev,
        messages: prev.messages.map((m) =>
          m.steerItemId === event.id ? { ...m, content: event.text } : m,
        ),
      };
    }

    case "message_upserted":
      // 单一投影 live 侧：终态 item 落盘即经与 reload 同源的 toMessage 投影合并。
      // 终态事件（assistant_message / tool_end / notice 等）随后到达时经
      // uuid 去重 / running 匹配失效自然空转，仅状态与副作用（审批收敛 /
      // fileRevision / isLoading）仍由事件驱动。
      return mergeProjectedMessage(prev, event.message, sessionId);

    case "messages_state": {
      // 投影快照（WS 订阅即发 / 断线重连对齐）：整体替换消息列表；本地未落盘的
      // queued 插话气泡保留（steering 队列在服务端注入前不进 transcript，全量
      // 替换会误删）。其余 local-only 状态（pendingApprovals / activeQuestion /
      // isLoading）不在快照范围，保持不变。
      const preserved = prev.messages.filter(
        (m) => m.steerState === "queued" && m.sessionId === sessionId,
      );
      return { ...prev, messages: [...toMessages(event.messages), ...preserved] };
    }

    case "projection_baseline": {
      // 投影基线（Phase 3，WS 订阅即发）：pill 读数整体恢复 + 水位归位。此后仅
      // 接受水位更大的 projection_delta（订阅先于快照读取的缓冲窗口内，陈旧
      // delta 防回退）；context_usage 无值投影为 null（pill 消失是合法态）。
      const cu = event.values.context_usage as ContextUsage | null | undefined;
      return { ...prev, contextUsage: cu ?? null, projectionSeq: event.as_of_seq };
    }

    case "projection_delta": {
      // 投影增量（Phase 3，live-only）：单键 whole-value。仅消费 context_usage
      // （pill 双通道之一，与 usage_updated 同源同值互不冲突）；turn_stats 无
      // 前端消费方，直接忽略。陈旧 delta（水位 ≤ 已应用）丢弃防回退。
      if (event.key !== "context_usage") return prev;
      if (event.as_of_seq <= prev.projectionSeq) return prev;
      const cu = event.value as ContextUsage | null | undefined;
      return { ...prev, contextUsage: cu ?? null, projectionSeq: event.as_of_seq };
    }

    case "assistant_delta":
      return {
        ...prev,
        messages: upsertAssistant(
          prev.messages,
          (m) => ({ ...m, content: m.content + event.text }),
          () => ({
            id: nextId("msg"),
            role: "assistant",
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            pending: true,
          }),
        ),
      };

    case "assistant_message": {
      // R4 血缘对键：uuid 命中（重连重放）→ 跳过。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      // 本事件是本轮流式文本的权威定稿：流式参数行（tool_call_start）会插在
      // pending assistant 消息与本事件之间，末条不再是 pending assistant，
      // upsert 的"仅看末条"会误新建同文消息（live 阶段重复渲染的根因）。
      // 改为从后往前定位最近一条 pending assistant（同会话）就地定稿
      // （uuid 回填对齐 tool_end 的 R4 模式）；仅整条流缺失 delta
      // （补齐路径）时才新建。
      const isPendingAssistant = (m: Message) =>
        m.role === "assistant" && m.pending === true && m.sessionId === sessionId;
      if (prev.messages.some(isPendingAssistant)) {
        return {
          ...prev,
          messages: updateMessage(prev.messages, isPendingAssistant, (m) => ({
            ...m,
            id: event.uuid ?? m.id,
            content: event.text,
            pending: false,
          })),
        };
      }
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: event.uuid ?? nextId("msg"),
            role: "assistant",
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            pending: false,
          },
        ],
      };
    }

    case "step_end": {
      // 一步（一次 LLM 调用）结束：把真实用量与完成时刻回填到该步的 assistant 消息，
      // 供轨迹视图展示真实 token / 耗时（替代按消息时间戳推算的固定 1s 刻度）。
      // 定位规则：从后往前找最近一条 assistant（含 pending），即本步产出的消息。
      const isAssistant = (m: Message) => m.role === "assistant" && m.sessionId === sessionId;
      if (!prev.messages.some(isAssistant)) return prev;
      return {
        ...prev,
        messages: updateMessage(prev.messages, isAssistant, (m) => ({
          ...m,
          stepUsage: event.usage,
          completedAt: new Date().toISOString(),
          stepIndex: { turn: event.turn, step: event.step },
        })),
      };
    }

    case "reasoning_delta":
      return {
        ...prev,
        messages: upsertAssistant(
          prev.messages,
          (m) => ({ ...m, thinking: (m.thinking ?? "") + event.text }),
          () => ({
            id: nextId("msg"),
            role: "assistant",
            content: "",
            timestamp: new Date().toISOString(),
            sessionId,
            pending: true,
            thinking: event.text,
          }),
        ),
      };

    case "tool_call_start":
      // 流式工具参数生成开始：LLM 正在生成 tool_use 参数（WriteFile 大文件等
      // 场景可持续数十秒），先建「正在生成参数」运行行（toolCallId 锚定），
      // tool_start 到达时按 call_id 复用该行转入执行态。
      {
        const progress = humanizeTool(event.name);
        return {
          ...prev,
          messages: [
            ...prev.messages,
            {
              id: nextId("tool"),
              role: "tool",
              content: `正在生成参数：${progress.pre}${progress.obj}`,
              timestamp: new Date().toISOString(),
              sessionId,
              toolName: event.name,
              toolCallId: event.call_id,
              toolStatus: "running",
            },
          ],
        };
      }

    case "tool_call_delta":
      // 参数生成增量：按 call_id 累积还原参数流（WS 层合帧，渲染频率为每帧
      // 至多一次）；content 仅承载进度短语，参数本体进 streamingArgs 由详情
      // 面板等宽块渲染。
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) => m.toolCallId === event.call_id && m.toolStatus === "running",
          (m) => ({
            ...m,
            // 进度短语用中文动作名（不暴露英文工具名）；参数本体仍在 streamingArgs。
            content: `正在生成参数：${(() => {
              const p = humanizeTool(m.toolName ?? "", m.toolArgs);
              return `${p.pre}${p.obj}`;
            })()}（${event.chars} 字符）`,
            streamingArgs: (m.streamingArgs ?? "") + event.delta,
          }),
        ),
      };

    case "tool_start": {
      // 子智能体委派工具：直接创建分支消息（携带 subagent 字段），后续
      // subagent_progress / subagent_done 原地更新，避免与 subagent_started 重复建消息。
      const isSubagentTool = SUBAGENT_TOOLS.has(event.name);
      // 流式参数行复用：tool_call_start 已按 call_id 建行 → 原地转为执行态
      //（开始执行即参数生成完毕）；无流式行（旧边车/非流式路径）才追加新行。
      const hasStreamLine =
        event.call_id != null &&
        prev.messages.some((m) => m.toolCallId === event.call_id && m.toolStatus === "running");
      // 进度文案用中文动作短语（不暴露英文工具名），参数已就绪可带宾语。
      const runningPhrase = humanizeTool(event.name, event.args);
      const runningText = `工具执行中：${runningPhrase.pre}${runningPhrase.obj}`;
      return {
        ...prev,
        // 兜底清理：已被常驻授权放行的工具不再有审批回填，同调用的待审批卡
        // 在 tool_start 时移除，避免幻影审批卡残留。优先按 tool_call_id
        // 精确配对（同一工具调用的两事件同 id）；卡片缺 id 才回退工具名，防止
        // auto 档 critic 转人工的同名待批卡被新一轮调用的 tool_start 误杀。
        pendingApprovals: prev.pendingApprovals.filter((p) => {
          if (p.event.type !== "permission_required" || p.event.request.tool_name !== event.name) {
            return true;
          }
          const cardCallId = p.event.request.tool_call_id;
          if (event.call_id != null && cardCallId != null) {
            return cardCallId !== event.call_id;
          }
          return false;
        }),
        messages: hasStreamLine
          ? updateMessage(
              prev.messages,
              (m) => m.toolCallId === event.call_id && m.toolStatus === "running",
              (m) => ({
                ...m,
                content: runningText,
                toolArgs: event.args,
                streamingArgs: undefined,
                ...(isSubagentTool ? { subagent: { label: event.name } } : {}),
              }),
            )
          : [
              ...prev.messages,
              {
                id: nextId("tool"),
                role: "tool",
                content: runningText,
                timestamp: new Date().toISOString(),
                sessionId,
                toolName: event.name,
                toolArgs: event.args,
                toolStatus: "running",
                ...(isSubagentTool ? { subagent: { label: event.name } } : {}),
              },
            ],
      };
    }

    case "tool_end": {
      const fileChanged = !event.is_error && FILE_MUTATING_TOOLS.has(event.name);
      // 工作流启动工具：从结果 JSON 提取 run 引用，时间线内嵌 WorkflowBranch 分支。
      const workflow =
        event.name === "WorkflowRun" && !event.is_error
          ? parseWorkflowRun(event.result)
          : undefined;
      // AskUserQuestion（R#7）：从结果 JSON 提取 question/answer/cancelled 回填
      // question 字段；tool_end 是该消息 content 的唯一写入点（回答后不再被
      // 乐观改写覆盖，消除瞬时跳变），与历史回读 toMessage 的解析同源。
      const question =
        event.name === "AskUserQuestion" && !event.is_error
          ? messageQuestion(event.result)
          : undefined;
      // 子智能体委派工具收尾时回填 agent_id（结果 JSON 顶层 agentId）：progress/done
      // 事件按 agent_id 精确归位的前提——无 progress 的快速完成分支也能被 done 命中。
      const subagentAgentId =
        SUBAGENT_TOOLS.has(event.name) && !event.is_error
          ? parseSubagentAgentId(event.result)
          : undefined;
      return {
        ...prev,
        fileRevision: prev.fileRevision + (fileChanged ? 1 : 0),
        messages: updateMessage(
          prev.messages,
          // 子智能体分支消息同样由 tool_end 收尾：content 写入引擎原始 JSON
          // （与历史回读一致，R#9），subagent_done 仅补写 subagent.result。
          (m) =>
            m.role === "tool" &&
            // interrupted 也接受收尾：本地中断乐观收尾后，仍在途的 tool_end 可能
            // 随后到达（工具恰在中断瞬间完成），此时以真实结果覆盖中断态。
            (m.toolStatus === "running" || m.toolStatus === "interrupted") &&
            // call_id 优先精确配对（流式参数行 / 并行同名调用）；旧事件流缺失时回退工具名。
            (event.call_id ? m.toolCallId === event.call_id : m.toolName === event.name),
          (m) => ({
            ...m,
            // R4 血缘对键：id 回填为 tool_result 条目 uuid（R2 同源，与 REST 历史
            // 回读 id 一致）；运行态 key 更换发生在收尾瞬间（内容同时定稿）。
            id: event.uuid ?? m.id,
            content:
              event.result ??
              (() => {
                const p = humanizeTool(event.name, m.toolArgs);
                return `工具${event.is_error ? "失败" : "完成"}：${p.pre}${p.obj}`;
              })(),
            toolStatus: event.is_error ? "error" : "success",
            toolReason: event.reason || undefined,
            ...(workflow ? { workflow } : {}),
            ...(question ? { question } : {}),
            ...(m.subagent && subagentAgentId
              ? { subagent: { ...m.subagent, agent_id: subagentAgentId } }
              : {}),
          }),
        ),
      };
    }

    case "usage_updated":
      // 每次模型调用后实时刷新上下文占比（快照随事件下发，长回合无需等 turn_end）。
      return { ...prev, contextUsage: event.context ?? prev.contextUsage };

    case "turn_end":
      // 单轮收口（轻载荷）：兜底刷新文件树，覆盖 bash/PowerShell 等间接文件操作；
      // 兜底清压缩态（compacting / compactionSource）：压缩无 turn 语义，终态事件若在
      // 断线窗口丢失，每轮收口是最后的回收点（防「压缩中」孤儿态）。运行态解锁由
      // run_end 统一负责，上下文占用快照随 usage_updated / run_end 下发。
      return {
        ...prev,
        fileRevision: prev.fileRevision + 1,
        compacting: false,
        compactionSource: null,
      };

    case "compaction_start":
      // 压缩子生命周期开启（bracket 开，§6.5）：记录来源（end 无 source 字段，
      // manual 解锁 isLoading 的判定依赖此处）并置压缩态；运行卡片由本事件单一
      // 驱动（补上旧设计中"引擎 notice live 广播"缺位的驱动点），重连恢复已补插
      // 未转正卡片时防重（转正后 content 切终态文案，不会被误判为打开中卡片）。
      return {
        ...prev,
        compacting: true,
        compactionSource: event.source,
        messages: prev.messages.some(
          (m) =>
            m.role === "notice" &&
            m.notice?.kind === "compact_running" &&
            //仅未转正卡片算「已存在」：转正后 content 切终态文案，须放行新卡片。
            (m.content === COMPACT_RUNNING_TEXT || m.content === COMPACT_AUTO_TEXT),
        )
          ? prev.messages
          : [...prev.messages, compactRunningCard(sessionId, event.source)],
      };

    case "compaction_summary": {
      // 压缩摘要（update 态）：分隔线就地转正，前后 token 随事件直带（替代旧
      // persist-先落线 + Finished 回填的两段机制）。R4 uuid 同源对键：uuid 即落盘
      // compacted notice 条目 id——persist 先经 message_upserted 投影建线时命中
      // 短路；后到时以 uuid 为 id 转正 / 建线，重读投影（toMessage）同 id 收敛，
      // 双到达顺序均不产生重复分隔线。摘要正文不进消息流（固定文案，与重读同构）。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      return {
        ...prev,
        messages: upsertCompactDivider(
          prev.messages,
          "compacted",
          COMPACTED_TEXT,
          sessionId,
          { pre: event.pre_tokens, post: event.post_tokens, count: event.messages_summarized },
          event.uuid ? { id: event.uuid } : undefined,
        ),
      };
    }

    case "compaction_prune": {
      // 工具结果裁剪（D6 轻量系统行，live-only 不落盘）：确定性段首次产出的
      // 常规清理提示——居中轻量行，不进压缩分隔线、无 bracket 语义。
      // 一次 run 内微压缩常连发多条，逐条追加会刷屏——与尾部紧邻的 tool_pruned
      // 行合并为单行滚动累计（中间被真实消息 / 分隔线打断则新起一行）。
      const last = prev.messages[prev.messages.length - 1];
      const count = event.count + (last?.notice?.kind === "tool_pruned" ? (last.notice.prune?.count ?? 0) : 0);
      const saved = event.tokens_saved + (last?.notice?.kind === "tool_pruned" ? (last.notice.prune?.tokens ?? 0) : 0);
      const savedText =
        saved >= 1000 ? `${(saved / 1000).toFixed(1).replace(/\.0$/, "")}K` : `${saved}`;
      const text = `已裁剪 ${count} 条超长工具结果 · 约 ${savedText} tokens`;
      if (last?.role === "notice" && last.notice?.kind === "tool_pruned") {
        const messages = prev.messages.slice(0, -1);
        messages.push({ ...last, content: text, notice: { kind: "tool_pruned", text, prune: { count, tokens: saved } } });
        return { ...prev, messages };
      }
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("notice"),
            role: "notice" as const,
            content: text,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: "tool_pruned", text, prune: { count: event.count, tokens: event.tokens_saved } },
          },
        ],
      };
    }

    case "compaction_end": {
      // 压缩终态（bracket 闭，§6.5）：与 start 无论 outcome 配对发射。轮中自动/
      // 反应式压缩（source ≠ manual）不得打断 isLoading（turn_end / run_end 收尾
      // 统一解锁）；手动压缩由本事件解锁。completed 且带 context 时刷新占用快照
      // （下一轮 usage_updated 以真实提示侧 token 校准）；失败/取消零值占位不刷新。
      const manual = prev.compactionSource === "manual";
      let messages = prev.messages;
      if (event.outcome === "completed") {
        // 零缩减终态无 summary 事件：start 插入的运行卡片未转正（content 仍为
        // 运行文案）→ 就地转成功分隔线防卡片孤儿；summary 已转正（带 token、
        // content 已切终态文案）或无卡片时原样保持。
        const dangling = messages.some(
          (m) =>
            m.role === "notice" &&
            m.notice?.kind === "compact_running" &&
            m.content === COMPACT_RUNNING_TEXT,
        );
        if (dangling) {
          messages = upsertCompactDivider(
            messages,
            "compacted",
            COMPACTED_TEXT,
            sessionId,
            {
              pre: event.pre_compact_tokens,
              post: event.post_compact_tokens,
              count: event.messages_summarized,
            },
          );
        }
      } else {
        // 失败 / 中止分隔线唯一驱动点：引擎已把终态可见 notice 落盘
        // （compact_failed / compaction_cancelled，dsh command/done{error} 对齐），
        // reload 由该 notice 重建同一分隔线。live 端 in-flight 卡片就地转终态，
        // uuid 用事件同源落盘 id（R4 对键）——两侧同 id 收敛，不产生重复分隔线；
        // 无 in-flight 兜底追加。
        messages = upsertCompactDivider(
          messages,
          event.outcome === "cancelled" ? "compaction_cancelled" : "compaction_failed",
          event.outcome === "cancelled" ? "压缩已中止" : "历史对话压缩失败",
          sessionId,
          undefined,
          event.uuid ? { id: event.uuid } : undefined,
        );
      }
      return {
        ...prev,
        compacting: false,
        compactionSource: null,
        isLoading: manual ? false : prev.isLoading,
        contextUsage:
          event.outcome === "completed" ? (event.context ?? prev.contextUsage) : prev.contextUsage,
        messages,
      };
    }

    case "notice": {
      // `goal_updated`：仅用于刷新 GoalBar（goalChanged 副作用），不追加到消息区。
      // `session_start`：仅后端落盘语义（确保会话文件可加载），前端不展示。
      // `agent_switched`：智能体切换由 chatStore 事件桥处理（状态回显 + toast），不进消息流。
      // `mode_changed`：模式两轴变更由 chatStore 事件桥处理（modeStore 回显），不进消息流。
      if (
        event.kind === "goal_updated" ||
        event.kind === "session_start" ||
        event.kind === "agent_switched" ||
        event.kind === "mode_changed"
      ) {
        return prev;
      }
      // 压缩族 notice 广播已退役（§6.5）：bracket（compaction_start / compaction_end）
      // 仅落盘隐藏审计，compacted 仅落盘投影（message_upserted），live 均不经本事件表达。
      // 整窗切换（NewContext）不再产生可见 notice：对模型而言它只是管理自身
      // 上下文的工具，UI 表达即工具卡片；后端落盘的 new_context notice 仅作
      // 重启边界恢复的隐藏审计记录（历史回读经 isHiddenNoticeKind 过滤）。
      // 其余系统通知（指令注入 / project_rule 等）：统一经 noticeToMessage 生成
      // （与历史回读同构）。R4 血缘对键：uuid 命中（重连重放 / 刷新恢复窗口）→
      // 跳过；新消息以 uuid 为 id（overrides 贯通，§8.4 阶段 1 缩水版），旧边车无
      // uuid 回退 nextId。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          noticeToMessage(event.kind, event.text, sessionId, event.uuid ? { id: event.uuid } : undefined),
        ],
      };
    }

    case "turn_context":
      // turn 启动前的上下文注入清单（live-only，历史回读无此事件）：以轻量 notice 追加，
      // groupTurns 将其挂到当前轮次（不打断分组），随 TurnGroup 过程区首位渲染（完成后随过程区折叠）。
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("turnctx"),
            role: "notice" as const,
            content: `上下文注入 · ${event.entries.length} 项`,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: "turn_context", text: `上下文注入 · ${event.entries.length} 项` },
            turnContext: event.entries,
          },
        ],
      };

    case "provider_retrying": {
      // 模型请求瞬时重试（live-only）：打开中的重试行就地更新进度，无打开行时新建。
      // 渲染层（groupTurns）将其挂入当前轮次过程区，不打断轮次分组。
      const text = `模型请求受限，正在第 ${event.attempt}/${event.max_retries} 次重试`;
      const retry = {
        attempt: event.attempt,
        max_retries: event.max_retries,
        delay_ms: event.delay_ms,
        reason: event.reason,
      };
      const messages = updateMessage(
        prev.messages,
        (m) => m.role === "notice" && m.notice?.kind === RETRY_ROW_OPEN,
        (m) => ({ ...m, content: text, notice: { kind: RETRY_ROW_OPEN, text }, retry }),
      );
      if (messages !== prev.messages) return { ...prev, messages };
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("retry"),
            role: "notice" as const,
            content: text,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: RETRY_ROW_OPEN, text },
            retry,
          },
        ],
      };
    }

    case "workspace_changes": {
      // 本轮改动文件就绪（live-only）：turn_uuid → seq 登记进独立血缘表，
      // 轮尾 ChangedFilesCard 按需拉取摘要与 diff。emit 晚于 turn_end 到达属正常时序。
      if (prev.changesByTurn[event.turn_uuid] === event.seq) return prev;
      return {
        ...prev,
        changesByTurn: { ...prev.changesByTurn, [event.turn_uuid]: event.seq },
      };
    }

    case "deliverables_presented": {
      // 本轮交付宣告（live-only）：坐标追加登记，同路径重复宣告以最新为准
      //（对齐 dsh presentedForClosing 的 first-seen path 去重语义）。
      const cur = prev.turnDeliverables[event.turn_uuid] ?? { presented: [] };
      const presented = [...cur.presented];
      for (const file of event.files) {
        const at = presented.findIndex((f) => f.path === file.path);
        if (at >= 0) presented[at] = file;
        else presented.push(file);
      }
      return {
        ...prev,
        turnDeliverables: {
          ...prev.turnDeliverables,
          [event.turn_uuid]: { ...cur, presented },
        },
      };
    }

    case "todo_updated": {
      const todos = (event.todos as TodoItem[]) ?? [];
      // 更新最近一条 TodoWrite 工具消息（从后往前），避免复用旧轮次的首条消息
      // 导致状态错乱；若不存在（如历史回读无工具消息）则追加一条作为轮内一步。
      // 摘要短语经 todoSummary 生成（与 toMessage 历史回读共用，R#8）。
      const hasTodo = prev.messages.some((m) => m.role === "tool" && m.toolName === "TodoWrite");
      const messages = hasTodo
        ? updateMessage(
            prev.messages,
            (m) => m.role === "tool" && m.toolName === "TodoWrite",
            (m) => ({
              ...m,
              content: todoSummary(todos),
              toolStatus: "success",
            }),
          )
        : [
            ...prev.messages,
            {
              id: nextId("todo"),
              role: "tool",
              content: todoSummary(todos),
              timestamp: new Date().toISOString(),
              sessionId,
              toolName: "TodoWrite",
              toolStatus: "success",
            } as Message,
          ];
      return { ...prev, messages, todos };
    }

    case "subagent_started": {
      // 兜底：tool_start 已为子智能体委派工具创建分支消息；仅当不存在
      // 运行中的同工具分支时才补建（兼容旧事件序 / 非工具路径触发的委派）。
      const exists = prev.messages.some(
        (m) =>
          m.role === "tool" &&
          m.toolStatus === "running" &&
          m.subagent?.label === event.label,
      );
      if (exists) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("sub"),
            role: "tool",
            content: `子智能体启动：${event.label}`,
            timestamp: new Date().toISOString(),
            sessionId,
            toolName: event.label,
            toolStatus: "running",
            subagent: { label: event.label },
          },
        ],
      };
    }

    case "subagent_progress": {
      // 匹配运行中的子 Agent 分支消息（并发多子代理不串门）：
      // 1. agent_id 精确匹配（分支认领后已固化 agent_id）；
      // 2. 尚无 agent_id 的运行分支按创建顺序 FIFO 认领——并行派发的多个
      //    SpawnAgent 按派发顺序启动，progress 首到者依次认领空位分支，
      //    认领即写入 agent_id 固化后续配对。
      // 不再按 label / 委派工具集合兜底（同 label 并发时会全部并入尾分支）；
      // 无匹配目标（如分支已收尾后的迟到 progress）安全丢弃。
      const running = (m: Message) =>
        m.role === "tool" && m.toolStatus === "running" && m.subagent !== undefined;
      const target = event.agent_id
        ? [...prev.messages].reverse().find((m) => running(m) && m.subagent!.agent_id === event.agent_id) ??
          prev.messages.find((m) => running(m) && m.subagent!.agent_id == null)
        : prev.messages.find((m) => running(m) && m.subagent!.agent_id == null);
      if (!target) return prev;
      return {
        ...prev,
        messages: prev.messages.map((m) => {
          if (m.id !== target.id) return m;
          const prevSub = m.subagent;
          const rows = prevSub?.history ?? [];
          let history = rows;
          // 子代理叙述行（live assistant）：thought 为全程正文累积快照（后端直接
          // 拼接，无分隔符），按前缀差值切行按序追加——每轮文本一行，与 reload
          // 路径「每轮一条 assistant 消息」的时间线同构。单行覆盖式更新会把工具
          // 调用之后产生的文本钉在旧行位置，导致分支乱序、尾部 result 去重失配。
          // 先于工具行处理：同一事件既携带新工具启动又携带文本增量时（节流合并），
          // 文本必然产生于该调用之前（模型先叙述再发起调用），先插叙述行保序。
          if (event.thought?.trim()) {
            const isNarr = (r: Message) => r.role === "assistant" && r.id.startsWith("subh-narr-");
            const combined = history.filter(isNarr).map((r) => r.content).join("");
            const thinking = event.thought_thinking ?? undefined;
            const narrRow = (content: string) => ({
              id: nextId("subh-narr"),
              role: "assistant" as const,
              content,
              thinking,
              timestamp: new Date().toISOString(),
            });
            if (event.thought.startsWith(combined)) {
              const delta = event.thought.slice(combined.length);
              // 差值按原文切片存储（不 trim），保证下一轮前缀比对仍成立。
              if (delta.trim()) history = [...history, narrRow(delta)];
            } else {
              // 前缀失配（旧数据混入/行内容被修剪）：兜底重建单行快照置尾。
              history = [...history.filter((r) => !isNarr(r)), narrRow(event.thought)];
            }
          }
          // 过程行生命周期对齐主干工具消息：start 追加 running 行（toolName/toolArgs
          // 随行携带），finish 按 status/result 回填最近一条同名 running 行的 content
          // （StepRow 详情据此展开，与 tool_end 同源）。
          if (event.last_tool_status != null) {
            let at = -1;
            for (let i = history.length - 1; i >= 0; i--) {
              const r = history[i];
              if (r.role === "tool" && r.toolName === event.last_tool && r.toolStatus === "running") {
                at = i;
                break;
              }
            }
            if (at >= 0) {
              history = history.map((r, i) =>
                i === at
                  ? {
                      ...r,
                      content: event.last_tool_result ?? r.content,
                      toolStatus: event.last_tool_status === "error" ? "error" : "success",
                    }
                  : r,
              );
            }
          } else if (event.last_tool) {
            // start 瞬间：last_tool 变化（或同名工具换了入参，JSON 文本比较）才追加，
            // 连续同名调用各占一行。
            const lastRow = history[history.length - 1];
            const lastArgsKey = lastRow?.toolArgs ? JSON.stringify(lastRow.toolArgs) : undefined;
            const nextArgsKey = event.last_tool_args
              ? JSON.stringify(event.last_tool_args)
              : undefined;
            if (lastRow?.toolName !== event.last_tool || lastArgsKey !== nextArgsKey) {
              history = [
                ...history,
                {
                  id: nextId("subh"),
                  role: "tool" as const,
                  toolName: event.last_tool,
                  toolArgs: event.last_tool_args ?? undefined,
                  toolStatus: "running" as const,
                  content: "",
                  timestamp: new Date().toISOString(),
                },
              ];
            }
          }
          return {
            ...m,
            subagent: {
              label: prevSub?.label ?? event.label,
              agent_id: event.agent_id,
              result: prevSub?.result,
              history,
              progress: {
                agent_id: event.agent_id,
                agent_type: event.label,
                thought: event.thought,
                last_tool: event.last_tool ?? undefined,
                tool_count: event.tool_count,
                tokens: event.tokens,
              },
            },
          };
        }),
      };
    }

    case "subagent_done":
      // 收尾子 Agent 分支：结果正文统一写入 subagent.result（reload 侧 DTO 同源，
      // SubAgentBranch 两路径渲染一致，R#9）；content 已由 tool_end 写入引擎
      // 原始 JSON，不再改写。匹配：agent_id 精确归位（并发收尾不串门）；分支尚无
      // agent_id（无 progress 且 tool_end 未回填）时按创建顺序 FIFO 认领首个
      // 运行空位分支。历史轮次分支已有 result 不会被误配；无匹配目标安全丢弃。
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) =>
            m.role === "tool" &&
            m.subagent !== undefined &&
            !m.subagent.result &&
            (event.agent_id
              ? m.subagent.agent_id === event.agent_id ||
                (m.subagent.agent_id == null && m.toolStatus === "running")
              : m.subagent.agent_id == null && m.toolStatus === "running"),
          (m) => ({
            ...m,
            toolStatus: "success",
            subagent: {
              ...m.subagent!,
              label: m.subagent!.label,
              result: parseSubagentResultOutput(event.result),
            },
          }),
        ),
      };

    case "run_end": {
      // run 终态单帧（退役 error/interrupted 独立事件）：解锁运行态 + 兜底刷新
      // 文件树。model_error 时追加错误行（noticeToMessage 与历史回读同构，
      // retriable 标记驱动重试按钮）；R4 血缘对键：uuid 命中（重连重放）→
      // 只收尾不重复追加。keepInbox：错误/中断收尾不降级 queued 气泡——后端
      // 错误路径不清队列，未注入条目随下一次 run 继续调度。
      const dup = event.uuid != null && prev.messages.some((m) => m.id === event.uuid);
      const failed = event.outcome === "model_error";
      // 残留工具收尾：run 已到终态，仍在 running 的工具不可能再产出结果（中断 /
      // 模型错误时 harness 不保证补发 ToolEnd）。统一置 interrupted 并清参数流，
      // 否则行首呼吸图标与「执行中… 暂无输出」会永久挂住，视觉上等同仍在思考。
      const finalized = prev.messages.map((m) =>
        m.toolStatus === "running" &&
        (!m.sessionId || !sessionId || m.sessionId === sessionId)
          ? { ...m, toolStatus: "interrupted", streamingArgs: undefined }
          : m,
      );
      return {
        ...prev,
        isLoading: false,
        fileRevision: prev.fileRevision + 1,
        runningSessions: prev.runningSessions.filter((id) => id !== sessionId),
        // 在途审批/提问卡兜底收口：后端 RunEnd 已清扫未决表并逐卡广播
        // `approval_resolved{cancelled}`（正常路径先于本帧到达并精确收卡）；
        // 此处兜底全收，防断线丢帧窗口幻影卡残留。
        pendingApprovals: [],
        activeQuestion: null,
        messages: failed && !dup
          ? [
              ...finalized,
              noticeToMessage(
                "error",
                event.errors?.join("\n") || "模型调用失败",
                sessionId,
                event.uuid ? { id: event.uuid } : undefined,
              ),
            ]
          : finalized,
      };
    }

    case "approval_auto_reviewed": {
      // Auto 档 Critical 调用的 AI 审核标记（live-only，非阻塞）：approve / deny 已
      // 由后端桥落定，按 call_id 回填到对应工具行的 aiReviewed 字段（行尾「AI审核」
      // 小标记，reason 供悬停提示），不再另建留痕行；escalate 不标记（审核意见已
      // 并入随后下发的审批卡 `request.reason`）。后端 Phase 1 先发全部 ToolStart
      // 再执行 before_tool_call，行必已存在。
      if (event.decision === "escalate") return prev;
      const decision: "approve" | "deny" = event.decision;
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) =>
            m.role === "tool" &&
            m.toolStatus === "running" &&
            (m.toolCallId === event.tool_call_id || m.toolName === event.tool_name),
          (m) => ({
            ...m,
            aiReviewed: { decision, reason: event.reason || undefined },
          }),
        ),
      };
    }

    case "permission_required":
    case "plan_proposed":
    case "directory_requested":
      return {
        ...prev,
        pendingApprovals: [...prev.pendingApprovals, { event }],
      };

    case "approval_resolved": {
      // 审批/提问/目录/计划卡唯一权威收口信号（无超时审批设计）：按 kind+key
      // 精确匹配在途卡并移除（发射点：人工回填真实结果 / 回合取消清扫 /
      // RunEnd 兜底）。终态不留痕——结果由工具执行行/失败行体现。
      const matches = (ev: EngineEvent): boolean => {
        switch (event.kind) {
          case "approval":
            return ev.type === "permission_required" && ev.request.tool_call_id === event.key;
          case "plan":
            return ev.type === "plan_proposed" && ev.plan === event.key;
          case "directory":
            return ev.type === "directory_requested" && ev.path === event.key;
          default:
            return false; // question 走 activeQuestion，单独处理
        }
      };
      return {
        ...prev,
        pendingApprovals: prev.pendingApprovals.filter((p) => !matches(p.event)),
        activeQuestion:
          event.kind === "question" && prev.activeQuestion?.tool_call_id === event.key
            ? null
            : prev.activeQuestion,
      };
    }

    case "question_requested": {
      // dsh 原则「事件不建行，行归 tool call」：提问即 AskUserQuestion 工具调用，
      // 行已由 tool_start 建立。本事件只设 activeQuestion 驱动提问卡，并把问题
      // 正文按 tool_call_id 挂回该运行行——tool_end 与投影合并（call_id 精确
      // 配对，缺失时回退工具名）据此收敛到同一行，消除 live 阶段提问双行重复。
      const pendingAsk = (m: Message) =>
        m.role === "tool" &&
        m.toolStatus === "running" &&
        m.sessionId === sessionId &&
        m.toolName === "AskUserQuestion" &&
        (m.toolCallId == null || m.toolCallId === event.tool_call_id);
      return {
        ...prev,
        activeQuestion: { message: event.message, schema: event.schema, tool_call_id: event.tool_call_id },
        messages: updateMessage(prev.messages, pendingAsk, (m) => ({
          ...m,
          toolCallId: event.tool_call_id,
          content: "提问中…",
          question: { message: event.message },
        })),
      };
    }

    default:
      return prev;
  }
}
