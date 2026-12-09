// 轨迹账本布局推导（对齐 dsh ui-trajectory 的 layout.ts 语义）。
// 纯数据层：消息 → 轮次行集 → 组模型，不含 React 依赖，便于复用与单测。
import { humanizeTool } from "../../constants/toolNames";
import type { Message } from "../../types/chat";
import type { Turn, TurnBlock } from "../chat/worklog/util";

/** 账本行 kind（对齐 dsh 轨迹 kind 语义；calls 为调用折叠摘要伪行）。 */
export type RowKind =
  | "user"
  | "assistant"
  | "thinking"
  | "tool"
  | "retry"
  | "context"
  | "compacted"
  | "calls";

/** 时间线泳道分配（对齐 dsh laneFor：输入/模型/工具 三泳道）。
 *  compacted 归模型道——压缩是模型侧上下文管理事件，不是用户输入。 */
export const LANE_FOR: Record<RowKind, number> = {
  user: 0,
  context: 0,
  assistant: 1,
  thinking: 1,
  compacted: 1,
  tool: 2,
  retry: 2,
  calls: 2,
};

/** 行模型：账本行 + 时间投影信息（startMs/endMs 供时间线 span 定位）。 */
export interface RowModel {
  key: string;
  kind: RowKind;
  text: string;
  message: Message;
  startMs: number | null;
  endMs: number | null;
  /** 距轮次开始的秒数（耗时列 duration 模式）。 */
  relSec: number | null;
  /** user 行挂请求序号（请求边界圆点用）。 */
  requestIndex?: number;
}

/** 组模型（对齐 dsh TrajectoryGroupModel）：轮内按 message / step N 切分。 */
export interface GroupModel {
  key: string;
  /** 组标题：`message`（助手叙述）或 `step N`（工具步骤）。 */
  title: string;
  /** 组描述：墙钟跨度 + 工具直方图（仅含工具行的组有值）。 */
  description?: string;
  rows: RowModel[];
}

/** 轮次 + 其行集/组集（主组件按页切片渲染）。 */
export interface TurnMeta {
  turn: Turn;
  index: number;
  rows: RowModel[];
  groups: GroupModel[];
}

/** 时间线投影模式（对齐 dsh TrajectoryTimelineMode 的 sequence / duration 两档）：
 *  - `sequence`：每个事件等宽、首尾相接（dsh 默认）——连续无空隙，适合看操作序列；
 *  - `timed`：按真实起止时刻投影——能看出占空比与空闲间隙，但短事件会被压成细线。 */
export type TimelineMode = "sequence" | "timed";

/** 时间线 span 投影（left/width 为百分比；startMs/endMs 为真实时刻，供 tooltip 展示）。
 *  isError 标记失败的调用行（对齐 dsh data-error：红色覆盖 kind 色）。 */
export interface TimelineSpan {
  key: string;
  kind: RowKind;
  left: number;
  width: number;
  lane: number;
  startMs: number;
  endMs: number;
  isError: boolean;
}

/** 时间线模型：span 集 + 轮次边界（0-1 分数，供竖线渲染）。 */
export interface TimelineModel {
  spans: TimelineSpan[];
  /** 每轮首事件在时间轴上的分数位置（对齐 dsh turnBoundaries）。 */
  boundaries: number[];
}

/** 行集 → 时间线 span（两种投影模式）。
 *  sequence：按行序等宽铺满（第 i 行占 [i/n, (i+1)/n)），保证连续无空隙；
 *  timed：按真实 startMs/endMs 归一化，时间戳缺失的行不参与投影。
 *  边界：sequence 取每轮首行的序号 / n；timed 取每轮首事件的真实时刻归一化（对齐 dsh）。 */
export function buildTimelineSpans(turnMetas: TurnMeta[], mode: TimelineMode): TimelineModel {
  const isError = (r: RowModel) => r.message.toolStatus === "error";
  if (mode === "sequence") {
    const rows = turnMetas.flatMap((m) => m.rows);
    const n = rows.length;
    if (n === 0) return { spans: [], boundaries: [] };
    const spans = rows.map((r, i) => ({
      key: r.key,
      kind: r.kind,
      left: i / n,
      width: 1 / n,
      lane: LANE_FOR[r.kind],
      startMs: r.startMs ?? 0,
      endMs: r.endMs ?? r.startMs ?? 0,
      isError: isError(r),
    }));
    // 边界 = 每轮首行在扁平序列中的序号（空轮跳过，对齐 dsh）。
    let offset = 0;
    const boundaries: number[] = [];
    for (const meta of turnMetas) {
      if (meta.rows.length === 0) continue;
      boundaries.push(offset / n);
      offset += meta.rows.length;
    }
    return { spans, boundaries };
  }
  const timedMetas = turnMetas
    .map((meta) => ({ meta, rows: meta.rows.filter((r) => r.startMs != null && r.endMs != null) }))
    .filter((m) => m.rows.length > 0);
  if (timedMetas.length === 0) return { spans: [], boundaries: [] };
  const all = timedMetas.flatMap((m) => m.rows);
  const t0 = Math.min(...all.map((r) => r.startMs as number));
  const t1 = Math.max(...all.map((r) => r.endMs as number));
  const span = Math.max(1, t1 - t0);
  const spans = all.map((r) => {
    const start = r.startMs as number;
    const end = r.endMs as number;
    // clamp 防御：时间戳乱序时保证 left/width 落在 [0,1]，避免负宽或超宽 span。
    const left = Math.min(1, Math.max(0, (start - t0) / span));
    const width = Math.min(1 - left, Math.max(0, (end - start) / span));
    return { key: r.key, kind: r.kind, left, width, lane: LANE_FOR[r.kind], startMs: start, endMs: end, isError: isError(r) };
  });
  // 边界 = 每轮首事件时刻归一化（对齐 dsh min(start)）。
  const boundaries = timedMetas.map((m) =>
    Math.min(1, Math.max(0, (Math.min(...m.rows.map((r) => r.startMs as number)) - t0) / span)),
  );
  return { spans, boundaries };
}

/** 时间解析：兼容 ISO 8601（流式）与毫秒数字符串（历史回读）。 */
export function parseTs(ts?: string): number | null {
  if (!ts) return null;
  if (/^\d+$/.test(ts)) return Number(ts);
  const t = new Date(ts).getTime();
  return Number.isFinite(t) ? t : null;
}

/** 相对秒 → 紧凑文案：<10s 一位小数，<60s 整秒，其余 1m 03s。 */
export function formatRelSeconds(sec: number): string {
  const s = Math.max(0, sec);
  if (s < 10) return `${s.toFixed(1).replace(/\.0$/, "")}s`;
  if (s < 60) return `${Math.round(s)}s`;
  const m = Math.floor(s / 60);
  return `${m}m ${String(Math.round(s % 60)).padStart(2, "0")}s`;
}

/** 耗时列文案：duration 模式 → 距轮次开始偏移（+1.2s）；clock 模式 → 墙钟 HH:MM:SS。 */
export function rowTimeText(row: RowModel, mode: "duration" | "clock"): string | null {
  if (row.startMs == null) return null;
  if (mode === "clock") {
    const d = new Date(row.startMs);
    return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`;
  }
  return `+${formatRelSeconds(row.relSec ?? 0)}`;
}

/** 过程块/回答 → 账本行（附带时间投影）。 */
function blockRow(block: TurnBlock): RowModel | null {
  const m = block.message;
  switch (block.kind) {
    case "thinking":
      return { key: `t-${m.id}`, kind: "thinking", text: (m.thinking ?? "").trim() || "思考中…", message: m, startMs: parseTs(m.timestamp), endMs: null, relSec: null };
    case "tool": {
      const phrase = humanizeTool(m.toolName || "", m.toolArgs);
      const obj = phrase.obj ? ` ${phrase.obj.trim()}` : "";
      const text = `${phrase.pre.replace(/\s+$/, "")}${obj}`;
      return { key: `tool-${m.id}`, kind: "tool", text, message: m, startMs: parseTs(m.timestamp), endMs: null, relSec: null };
    }
    case "narrative":
      return { key: `as-${m.id}`, kind: "assistant", text: m.content.trim() || "…", message: m, startMs: parseTs(m.timestamp), endMs: null, relSec: null };
    case "notice":
      return { key: `n-${m.id}`, kind: "compacted", text: m.notice?.text || "通知", message: m, startMs: parseTs(m.timestamp), endMs: null, relSec: null };
    default:
      return null;
  }
}

/** 轮内行集构建：user → context → blocks（thinking/tool/narrative/retry）→ compacted；
 *  startMs/endMs 供时间线投影（优先真实 completedAt，缺失回退 startMs+1000），relSec 供耗时列。
 *  请求边界：有 stepIndex 的 assistant 行按 (turn, step) 去重后依次编号；
 *  无实测数据（历史回读）时回退为每轮 1 个请求（挂在 user 行）。 */
export function buildTurnRows(turn: Turn, turnIndex: number): RowModel[] {
  const rows: RowModel[] = [];
  const turnStartMs = parseTs(turn.user?.timestamp);
  if (turn.user && turn.user.content.trim()) {
    rows.push({
      key: `u${turnIndex}`,
      kind: "user",
      text: turn.user.content.trim(),
      message: turn.user,
      startMs: parseTs(turn.user.timestamp),
      endMs: null,
      relSec: 0,
    });
  }
  for (const c of turn.turnContext ?? []) {
    const text = c.detail || c.source || "上下文注入";
    rows.push({
      key: `ctx${turnIndex}-${rows.length}`,
      kind: "context",
      text,
      message: { id: `ctx-${turn.id}-${rows.length}`, role: "notice", content: "", timestamp: "" } as Message,
      startMs: null,
      endMs: null,
      relSec: null,
    });
  }
  for (const b of turn.blocks) {
    const r = blockRow(b);
    if (r) rows.push(r);
  }
  // 时间投影：优先用真实完成时刻（step_end 回填的 completedAt），
  // 缺失时回退固定 1s 刻度（历史回读无实测值）。
  // 不用 next.startMs 封口——消息时间戳可能跨时钟源乱序，封口会把长间隙画成前行宽 span（泳道连成一条）。
  for (const r of rows) {
    if (r.startMs == null) continue;
    const done = parseTs(r.message.completedAt);
    r.endMs = done != null && done > r.startMs ? done : r.startMs + 1000;
  }
  // relSec 真实计算：各行相对轮次起点（user.startMs）的秒偏移。
  for (const r of rows) {
    if (r.relSec == null && r.startMs != null && turnStartMs != null) {
      r.relSec = (r.startMs - turnStartMs) / 1000;
    }
  }
  // 请求边界编号：按 stepIndex 的 (turn, step) 首次出现顺序编号，挂到该 assistant 行。
  const seenSteps = new Map<string, number>();
  for (const r of rows) {
    const si = r.message.stepIndex;
    if (!si) continue;
    const k = `${si.turn}\0${si.step}`;
    let idx = seenSteps.get(k);
    if (idx == null) {
      idx = seenSteps.size + 1;
      seenSteps.set(k, idx);
    }
    r.requestIndex = idx;
  }
  // 无实测 step 数据（历史回读）：回退为每轮 1 个请求，挂在 user 行。
  if (seenSteps.size === 0) {
    const userRow = rows.find((r) => r.kind === "user");
    if (userRow) userRow.requestIndex = 1;
  }
  return rows;
}

/** 组描述（对齐 dsh groupDescription）：墙钟跨度 + 工具直方图，如 `1.5s · bash×6`。
 *  仅含工具行的组有描述；无工具行返回 null。 */
export function groupDescription(rows: RowModel[]): string | null {
  const toolRows = rows.filter((r) => r.kind === "tool");
  if (toolRows.length === 0) return null;
  // 跨度 = 工具序列首尾 startMs 差（不依赖 endMs——endMs 是固定 1s 显示刻度）。
  const start = toolRows[0].startMs ?? 0;
  const end = toolRows[toolRows.length - 1].startMs ?? start;
  const spanSec = Math.max(0, (end - start) / 1000);
  const hist = new Map<string, number>();
  for (const r of toolRows) {
    const name = r.message.toolName || "tool";
    hist.set(name, (hist.get(name) ?? 0) + 1);
  }
  const parts = [...hist.entries()].map(([name, n]) => (n > 1 ? `${name}×${n}` : name));
  return `${formatRelSeconds(spanSec)} · ${parts.join(" · ")}`;
}

/** 轮内行集 → 组集（对齐 dsh 组归属规则）：
 *  - 连续 tool 行归入同一 `step N` 组（每次从非工具行转入工具行时 N 递增）；
 *  - 连续 assistant（叙述）行归入同一 `message` 组；
 *  - thinking / notice / retry / context 归入当前组，无当前组时开 `message` 组；
 *  - user 行不参与分组（渲染在组外，位于轮头之下）。 */
export function buildTurnGroups(rows: RowModel[], turnIndex: number): GroupModel[] {
  const groups: GroupModel[] = [];
  let stepNo = 0;
  let current: GroupModel | null = null;
  let currentKind: "message" | "step" | null = null;

  const open = (title: string, kind: "message" | "step") => {
    current = { key: `g${turnIndex}-${groups.length}`, title, rows: [] };
    currentKind = kind;
    groups.push(current);
  };

  for (const r of rows) {
    if (r.kind === "user") continue;
    if (r.kind === "tool") {
      if (currentKind !== "step") {
        stepNo += 1;
        open(`step ${stepNo}`, "step");
      }
      current!.rows.push(r);
      continue;
    }
    if (r.kind === "assistant") {
      if (currentKind !== "message") open("message", "message");
      current!.rows.push(r);
      continue;
    }
    if (!current) open("message", "message");
    current!.rows.push(r);
  }

  for (const g of groups) {
    const desc = groupDescription(g.rows);
    if (desc) g.description = desc;
  }
  return groups;
}

/** 账本扁平条目（虚拟化用）：轮头 / 组头 / 行 / 调用摘要 / 空态。
 *  高度固定，供虚拟化 estimateSize 直接映射，无需动态测量。 */
export type LedgerItem =
  | { type: "turn"; key: string; meta: TurnMeta }
  | { type: "group"; key: string; meta: TurnMeta; group: GroupModel }
  | { type: "row"; key: string; meta: TurnMeta; row: RowModel }
  | { type: "summary"; key: string; meta: TurnMeta; rows: RowModel[] }
  | { type: "empty"; key: string; meta: TurnMeta };

/** 条目高度（px）：轮头 30 / 组头 36 / 行 30 / 摘要 20 / 空态 30。 */
export const LEDGER_ITEM_HEIGHT: Record<LedgerItem["type"], number> = {
  turn: 30,
  group: 36,
  row: 30,
  summary: 20,
  empty: 30,
};

/** 折叠态（三态互不干扰，对齐 dsh）。 */
export interface LedgerCollapseState {
  /** 整轮折叠：仅保留工具摘要行。 */
  collapseTurns: boolean;
  /** 仅工具行折叠为摘要（组头与其余行保留）。 */
  collapseTools: boolean;
  /** 单组折叠（组 key 集合）。 */
  collapsedGroups: Set<string>;
}

/** 轮次元数据 → 扁平账本条目（虚拟化输入）。
 *  顺序：轮头 → user 行 → 各组（组头 + 行/摘要）→ 空态。 */
export function buildLedgerItems(turnMetas: TurnMeta[], state: LedgerCollapseState): LedgerItem[] {
  const items: LedgerItem[] = [];
  for (const meta of turnMetas) {
    items.push({ type: "turn", key: `turn-${meta.turn.id}`, meta });
    const toolRows = meta.rows.filter((r) => r.kind === "tool");
    if (state.collapseTurns) {
      if (toolRows.length > 0) {
        items.push({ type: "summary", key: `sum-${meta.turn.id}`, meta, rows: toolRows });
      } else {
        items.push({ type: "empty", key: `empty-${meta.turn.id}`, meta });
      }
      continue;
    }
    const userRow = meta.rows.find((r) => r.kind === "user");
    if (userRow) items.push({ type: "row", key: userRow.key, meta, row: userRow });
    for (const g of meta.groups) {
      items.push({ type: "group", key: g.key, meta, group: g });
      if (state.collapsedGroups.has(g.key)) continue;
      const groupToolRows = g.rows.filter((r) => r.kind === "tool");
      for (const r of g.rows) {
        if (r.kind === "tool") continue;
        items.push({ type: "row", key: r.key, meta, row: r });
      }
      if (state.collapseTools && groupToolRows.length > 0) {
        items.push({ type: "summary", key: `sum-${g.key}`, meta, rows: groupToolRows });
      } else {
        for (const r of groupToolRows) items.push({ type: "row", key: r.key, meta, row: r });
      }
    }
    if (meta.rows.length === 0) items.push({ type: "empty", key: `empty-${meta.turn.id}`, meta });
  }
  return items;
}
