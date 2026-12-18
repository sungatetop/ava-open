import type { ContextEntry } from "../../../types/engine";
import type { Message, TodoStatus } from "../../../types/chat";
import {
  cacheHitRate,
  formatCacheHitPercent,
  sumCacheBuckets,
  type CacheBuckets,
} from "../../../utils/tokenUsage";

/** 状态 → 颜色 / 文案 / 图标语义。 */
export function statusMeta(status?: string) {
  switch (status) {
    case "success":
      return { dot: "ok", label: "完成" };
    case "error":
      return { dot: "danger", label: "失败" };
    case "running":
      return { dot: "run", label: "执行中…" };
    default:
      return { dot: "ok", label: "" };
  }
}

/** Todo 状态 → 中文标签（镜像 Qbot STATUS_LABELS）。 */
export const TODO_STATUS_LABELS: Record<TodoStatus, string> = {
  pending: "待执行",
  in_progress: "进行中",
  completed: "已完成",
};

/** 把扁平工具消息重组成轮次。 */
export interface TurnBlock {
  kind: "narrative" | "tool" | "thinking" | "retry" | "notice";
  message: Message;
}

export interface Turn {
  id: string;
  user?: Message;
  /** 有序内容块：中间叙述（assistant 短文本/思考）、工具步骤与各类 notice 交错排列，
   *  全部按发生时间真实落位。 */
  blocks: TurnBlock[];
  /** 最终回答（最后一个有正文的 assistant，无后续工具跟随）。 */
  answer?: Message;
  /** 重新生成的分支版本（index 升序含版本 1）。存在时按版本切换展示，
   *  顶层 blocks/answer 始终为最新版本内容。 */
  versions?: TurnVersion[];
  /** turn 启动前上下文注入清单（live-only，持续显示在组首位）。 */
  turnContext?: ContextEntry[];
}

/** 重新生成的分支版本（index 1 起；blocks/answer 为该版本内容）。 */
export interface TurnVersion {
  index: number;
  blocks: TurnBlock[];
  answer?: Message;
}

/** 消息时间解析：兼容 ISO 8601（流式）与毫秒数字符串（历史回读，后端从 uuid 落盘毫秒还原）。 */
function parseTs(ts?: string): number | null {
  if (!ts) return null;
  if (/^\d+$/.test(ts)) return Number(ts);
  const t = new Date(ts).getTime();
  return Number.isFinite(t) ? t : null;
}

/** 任务耗时文案：用户消息 → 最终回答的时间差（"3m 42s" / "42s"）；
 *  合成 thinking 块的 timestamp 为前端时刻不可靠，故起点取 user 消息；
 *  回答尚未落定或时间不可算时返回 null（调用方降级为步数文案）。 */
export function turnDurationText(turn: Turn): string | null {
  const start = parseTs(turn.user?.timestamp) ?? parseTs(turn.blocks[0]?.message.timestamp);
  const end = turn.answer && !turn.answer.pending ? parseTs(turn.answer.timestamp) : null;
  if (start === null || end === null) return null;
  const ms = end - start;
  if (!Number.isFinite(ms) || ms < 0) return null;
  const totalSec = Math.round(ms / 1000);
  if (totalSec < 60) return `${totalSec}s`;
  return `${Math.floor(totalSec / 60)}m ${totalSec % 60}s`;
}

/** 轮级缓存三桶汇总：遍历该轮当前版本的全部消息（每步 assistant 各带一条 stepUsage，
 *  中间叙述与最终回答都计入）。无任何 stepUsage（历史回读 / 模型无缓存）返回 null。 */
function turnCacheBuckets(turn: Turn): CacheBuckets | null {
  const acc: CacheBuckets = { input_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 };
  let seen = false;
  const take = (m?: Message) => {
    const usage = m?.stepUsage;
    if (!usage) return;
    const next = sumCacheBuckets(seen ? acc : null, usage);
    acc.input_tokens = next.input_tokens;
    acc.cache_read_tokens = next.cache_read_tokens;
    acc.cache_write_tokens = next.cache_write_tokens;
    seen = true;
  };
  for (const block of turn.blocks) take(block.message);
  take(turn.answer);
  return seen ? acc : null;
}

/** 轮级缓存命中率文案（ADR-016 D3 第二展示面）：口径同会话级，三桶无活动返回 null。 */
export function turnCacheHitText(turn: Turn): string | null {
  const buckets = turnCacheBuckets(turn);
  if (!buckets) return null;
  const rate = cacheHitRate(buckets);
  return rate === null ? null : `缓存命中 ${formatCacheHitPercent(rate)}`;
}

/** 判断 assistant 消息是否为"纯思考块"：无正文、仅有 thinking。
 *  这类消息是模型在工具调用之间输出的 reasoning，不单独结束回合。 */function isThinkingOnly(m: Message): boolean {
  if (m.role !== "assistant") return false;
  const hasContent = typeof m.content === "string" && m.content.trim().length > 0;
  return !hasContent && Boolean(m.thinking);
}

/** ── buildVersion 合成对象复用缓存 ──
 *  groupTurns 随 store 每次 messages 变更全量重跑；若合成 thinking 块/回答对象与
 *  累积思考字符串每次全新（字符串 concat 必产生新引用），下游 Markdown（React.memo）
 *  的 content 身份失效，展开的长过程段每个流式事件都重解析数百块 markdown（主线程
 *  冻结的主导成本）。以下缓存以 store 消息对象（身份稳定）为 key，值相等时复用上次
 *  合成对象；判定必须用值相等而非引用相等。key 取 store 消息对象 → 基础消息被替换
 *  （tool_end 等）时 key 必然 miss，自动重建，无陈旧风险。 */
const thinkingBlockCache = new WeakMap<Message, { thinking: string; block: TurnBlock }>();
const pendingAnswerCache = new WeakMap<Message, { thinking: string; seed: string; answer: Message }>();
const mergedAnswerCache = new WeakMap<Message, { thinking: string; merged: Message }>();

/** 单版本消息流 → 过程块与回答：原 groupTurns 循环体内「非 user 消息归组」逻辑整体随迁
 *  （flush、pendingThinking、tool 降级 answer、各类 notice 按发生时间落位、turnContext），行为不变。
 *  独立渲染类 notice/system 收集进 standalone，由调用方紧跟该版本轮次之后呈现。 */
function buildVersion(
  msgs: Message[],
  thinkingSeed: string,
): {
  blocks: TurnBlock[];
  answer?: Message;
  turnContext?: ContextEntry[];
  standalone: Message[];
} {
  const blocks: TurnBlock[] = [];
  let answer: Message | undefined;
  let turnContext: ContextEntry[] | undefined;
  const standalone: Message[] = [];
  /** 跨工具累积的中间思考（reasoning_delta 在 tool_started 之后产生的 thinking-only 块）。 */
  let pendingThinking = "";
  /** 累积思考的起始时刻（首条 thinking-only 消息的真实 timestamp）。
   *  合成 thinking 块必须沿用该时刻，不能用 new Date()——否则轨迹时间线会把
   *  思考行画到「当前时刻」，把整条时间轴拉长到数小时，其余事件全挤在左端。 */
  let pendingThinkingStart: string | undefined;

  /** 将未定位的跨工具思考落位为 thinking 块（id/sessionId 取锚点消息），保持其在
   *  后续消息（工具/压缩通知）之前的时序位置。 */
  const flushPendingThinking = (anchor: Message) => {
    if (!pendingThinking) return;
    const cached = thinkingBlockCache.get(anchor);
    if (cached && cached.thinking === pendingThinking) {
      blocks.push(cached.block);
    } else {
      const block: TurnBlock = {
        kind: "thinking",
        message: {
          id: `thinking-${anchor.id}`,
          role: "assistant",
          content: "",
          timestamp: pendingThinkingStart ?? anchor.timestamp,
          sessionId: anchor.sessionId,
          thinking: pendingThinking,
          pending: false,
        },
      };
      thinkingBlockCache.set(anchor, { thinking: pendingThinking, block });
      blocks.push(block);
    }
    pendingThinking = "";
    pendingThinkingStart = undefined;
  };

  const flush = () => {
    if (answer) {
      // 把累积的 thinking-only 思考挂到最终回答上（回答自身若已带 thinking 则前置拼接）。
      if (pendingThinking) {
        const mergedThinking = (answer.thinking ? answer.thinking + "\n\n" : "") + pendingThinking;
        const cached = mergedAnswerCache.get(answer);
        if (cached && cached.thinking === mergedThinking) {
          answer = cached.merged;
        } else {
          const merged = { ...answer, thinking: mergedThinking };
          mergedAnswerCache.set(answer, { thinking: mergedThinking, merged });
          answer = merged;
        }
        pendingThinking = "";
        pendingThinkingStart = undefined;
      }
    } else if (pendingThinking) {
      // 流式中回合还没有最终回答但已有思考：合成一个 pending assistant 展示思考过程
      const anchor = msgs[0];
      const cached = anchor ? pendingAnswerCache.get(anchor) : undefined;
      if (cached && cached.thinking === pendingThinking && cached.seed === thinkingSeed) {
        answer = cached.answer;
      } else {
        answer = {
          id: `thinking-${thinkingSeed}`,
          role: "assistant",
          content: "",
          timestamp: pendingThinkingStart ?? new Date().toISOString(),
          sessionId: msgs[0]?.sessionId,
          thinking: pendingThinking,
          pending: true,
        };
        if (anchor) pendingAnswerCache.set(anchor, { thinking: pendingThinking, seed: thinkingSeed, answer });
      }
      pendingThinking = "";
      pendingThinkingStart = undefined;
    }
  };

  for (const m of msgs) {
    if (m.role === "tool") {
      // 若此前有"回答候选"（中间叙述文本），工具到来时降级为 narrative 块，保持同一轮次。
      if (answer && answer.content.trim()) {
        blocks.push({ kind: "narrative", message: answer });
      }
      answer = undefined;
      // 工具到来前若有未落定的 thinking-only 思考：以 thinking 块保留在工具的时序位置。
      flushPendingThinking(m);
      blocks.push({ kind: "tool", message: m });
    } else if (m.role === "assistant") {
      if (isThinkingOnly(m)) {
        // thinking-only 块：累积，不结束回合，待下一条正文/工具/回答到来时定位呈现。
        // 记录首条的真实时刻，供合成块沿用（不能用 new Date()，见 pendingThinkingStart 注释）。
        if (!pendingThinkingStart) pendingThinkingStart = m.timestamp;
        pendingThinking = (pendingThinking ? pendingThinking + "\n\n" : "") + (m.thinking ?? "");
        continue;
      }
      // 有正文的 assistant：先作为"回答候选"暂存；若后续有工具则降级为叙述文本。
      // 消息自带的 thinking（如 transcript 中 thinking+text 同条）随正文保留，不并入后续回答。
      answer = m;
    } else if (m.role === "notice" && m.notice?.kind === "turn_context") {
      // turn 上下文注入清单（live-only）：挂到轮次，随 TurnGroup 首位持续显示，
      // 不作为独立消息打断轮次分组。
      turnContext = m.turnContext;
    } else if (m.role === "notice") {
      // 其余 notice（指令注入、压缩、模型重试、运行信令等）：作为普通消息按发生时间
      // 真实显示，压入过程区保留时序位——不 flush 回答候选、不拆分分组、不孤立排队尾。
      // 渲染由 TurnGroup 按 notice kind 条件分发（MessageItem 已按 kind 分支）。
      flushPendingThinking(m);
      blocks.push({ kind: "notice", message: m });
    } else {
      // system：独立渲染（先 flush 收尾思考，紧跟轮次之后呈现）。
      flush();
      standalone.push(m);
    }
  }
  flush();
  return { blocks, answer, turnContext, standalone };
}

/** 判断散块中是否存在能开启 implicit 组的消息（tool / 有正文 assistant / 挂组类 notice）：
 *  仅孤立思考的散块在原实现中不建组（flush 时丢弃），此处保持同一语义。 */
function anchorsImplicitGroup(m: Message): boolean {
  if (m.role === "tool") return true;
  if (m.role === "assistant") return !isThinkingOnly(m);
  // 所有 notice（含压缩/重试/指令注入/上下文注入）都作为过程块按发生时间渲染，
  // 可开启 implicit 组；turn_context 归入 TurnGroup 首位清单。
  if (m.role === "notice") return true;
  return false;
}

/** 按版本组装 turn 的结果：顶层内容（取最新版本）+ 全部版本列表 + 独立渲染消息。 */
interface DraftBuild {
  blocks: TurnBlock[];
  answer?: Message;
  turnContext?: ContextEntry[];
  versions?: TurnVersion[];
  standalone: Message[];
}

/** 对一个 turn 草稿的版本桶分别跑 buildVersion 并组装：顶层 blocks/answer 取最大
 *  index 版本；存在 >1 个版本（即存在 index>1 的桶）时设置 versions（按 index 升序含版本 1）。 */
function assembleTurn(
  buckets: Map<number, Message[]>,
  thinkingSeedFor: (index: number) => string,
): DraftBuild {
  const indexes = [...buckets.keys()].sort((a, b) => a - b);
  // 空 draft（相邻 user / queued 过滤后无任何内容块）：返回空组装，仅保留 user 轮次。
  if (indexes.length === 0) return { blocks: [], standalone: [] };
  const built = indexes.map((idx) => ({
    index: idx,
    ...buildVersion(buckets.get(idx)!, thinkingSeedFor(idx)),
  }));
  const latest = built[built.length - 1];
  const branched = indexes.some((idx) => idx > 1);
  return {
    blocks: latest.blocks,
    ...(latest.answer ? { answer: latest.answer } : {}),
    ...(latest.turnContext ? { turnContext: latest.turnContext } : {}),
    ...(branched
      ? {
          versions: built.map((v) => ({
            index: v.index,
            blocks: v.blocks,
            ...(v.answer ? { answer: v.answer } : {}),
          })),
        }
      : {}),
    standalone: built.flatMap((v) => v.standalone),
  };
}

/** ── 轮对象身份复用缓存 ──
 *  groupTurns 随 store 每次 messages 变更全量重跑；若每次都给未变更的轮产出新 Turn
 *  对象，下游 memo 的轮级组件（MessageList 的 TurnItem）浅比较必然失败，整棵消息
 *  子树（含数千 fiber）每次流式事件都要重新 reconcile，实测 99 条消息约 60-100ms
 *  主线程阻塞。缓存以轮 id 为 key、以「构成该轮的消息对象数组」做逐元素身份比较：
 *  完全没有变化的轮直接返回上次的 Turn 对象，下游据此整轮 bail，成本收敛到
 *  「实际发生变化的轮」。消息对象由 store 妥善替换（不可变更新），元素身份相同即
 *  内容必然相同，无陈旧风险。 */
const turnCache = new Map<string, { key: Message[]; turn: Turn }>();

export function groupTurns(messages: Message[]): Turn[] {
  const turns: Turn[] = [];
  /** 本次产出的轮 id 集合：结束后据此清理缓存，避免已删除轮长期驻留。 */
  const seen = new Set<string>();
  /** 取缓存轮：构成该轮的消息对象逐元素身份一致时复用上次的 Turn 对象。 */
  const reusedTurn = (id: string, key: Message[]): Turn | undefined => {
    const cached = turnCache.get(id);
    if (!cached || cached.key.length !== key.length) return undefined;
    for (let i = 0; i < key.length; i++) if (cached.key[i] !== key[i]) return undefined;
    // 命中即标记存活：否则末尾清理会把它当作已消失轮删掉，导致下次必然重建，
    // Turn 对象在「复用/新建」间交替，下游 memo 轮级组件每次都被击穿。
    seen.add(id);
    return cached.turn;
  };
  const rememberTurn = (turn: Turn, key: Message[]) => {
    turnCache.set(turn.id, { key, turn });
    seen.add(turn.id);
  };

  /** user turn 草稿：turn 内消息按 branch.index 分版本桶（无 branch = 版本 1，
   *  live 流式阶段约定；user 消息本身不进任何桶，带 branch 的消息必然在某个 user 之后）。 */
  interface Draft {
    id: string;
    user: Message;
    buckets: Map<number, Message[]>;
  }
  let current: Draft | null = null;
  /** 无 user 前缀的散块累积（implicit 组，保持原行为，不参与版本分桶）。 */
  let loose: Message[] = [];

  /** 独立渲染类 notice/system：紧跟散块组之后呈现（原 flush + 独立 push 语义）。
   *  轮对象同样走身份复用缓存（成员消息对象未变则整轮 bail）。 */
  const pushStandalone = (standalone: Message[]) => {
    for (const s of standalone) {
      const cached = reusedTurn(s.id, [s]);
      if (cached) turns.push(cached);
      else {
        const turn: Turn = { id: s.id, blocks: [], answer: s };
        rememberTurn(turn, [s]);
        turns.push(turn);
      }
    }
  };

  const flushLoose = () => {
    if (loose.length === 0) return;
    const msgs = loose;
    loose = [];
    // 仅孤立思考与独立渲染类散块：不建组（原实现无 current 承接时 flush 丢弃思考，
    // 避免空白块），独立渲染消息照常呈现。例外：流式中的孤立思考（pending）仍建组，
    // 由 buildVersion 末尾 flush 合成 pending 回答实时展示——团队成员时间轴无 user
    // 锚点，思考期间唯一消息即 pending thinking-only，按原规则丢弃会导致思考全程空白、
    // 思考结束后（首个工具/正文锚点到来）才一次性显示。历史回读的消息 pending=false，
    // 维持丢弃语义不变。
    if (!msgs.some(anchorsImplicitGroup)) {
      const hasPendingThinking = msgs.some((m) => isThinkingOnly(m) && m.pending);
      if (!hasPendingThinking) {
        pushStandalone(msgs.filter((m) => !isThinkingOnly(m)));
        return;
      }
    }
    const built = buildVersion(msgs, `implicit-${msgs[0].id}`);
    if (built.blocks.length > 0 || built.answer) {
      const id = `implicit-${msgs[0].id}`;
      const cached = reusedTurn(id, msgs);
      if (cached) turns.push(cached);
      else {
        const turn: Turn = {
          id,
          blocks: built.blocks,
          ...(built.answer ? { answer: built.answer } : {}),
          ...(built.turnContext ? { turnContext: built.turnContext } : {}),
        };
        rememberTurn(turn, msgs);
        turns.push(turn);
      }
    }
    pushStandalone(built.standalone);
  };

  const flushDraft = () => {
    if (!current) return;
    const draft = current;
    current = null;
    const built = assembleTurn(draft.buckets, (idx) => (idx === 1 ? draft.id : `${draft.id}-v${idx}`));
    // 该轮的全部构成消息（user 在前，其余按桶内顺序）：任一对象身份变化即重建轮。
    const key: Message[] = [draft.user];
    for (const m of draft.buckets.values()) key.push(...m);
    const cached = reusedTurn(draft.id, key);
    if (cached) {
      turns.push(cached);
    } else {
      const turn: Turn = {
        id: draft.id,
        user: draft.user,
        blocks: built.blocks,
        ...(built.answer ? { answer: built.answer } : {}),
        ...(built.versions ? { versions: built.versions } : {}),
        ...(built.turnContext ? { turnContext: built.turnContext } : {}),
      };
      rememberTurn(turn, key);
      turns.push(turn);
    }
    // 轮内独立渲染类 notice/system：紧跟轮次之后呈现。
    pushStandalone(built.standalone);
  };

  // ── 第一遍：线性扫描，user 消息开启 turn 并建版本桶，turn 内消息按 branch.index 入桶 ──
  for (const m of messages) {
    if (m.role === "user") {
      flushLoose();
      flushDraft();
      current = { id: m.id, user: m, buckets: new Map() };
      continue;
    }
    if (current) {
      const idx = m.branch && m.branch.index > 1 ? m.branch.index : 1;
      const bucket = current.buckets.get(idx);
      if (bucket) bucket.push(m);
      else current.buckets.set(idx, [m]);
      continue;
    }
    // 无 user 前缀的散块：implicit 组 / 独立渲染（原行为，不参与版本分桶）。
    loose.push(m);
  }
  // ── 第二遍：各桶分别归组成版本（flushLoose / flushDraft 内完成）──
  flushLoose();
  flushDraft();
  // 清理已消失的轮缓存（切会话 / 删除消息 / 重新生成）：
  for (const id of turnCache.keys()) if (!seen.has(id)) turnCache.delete(id);
  // 丢弃空轮（无任何内容）
  return turns.filter((t) => t.user || t.blocks.length > 0 || t.answer);
}
