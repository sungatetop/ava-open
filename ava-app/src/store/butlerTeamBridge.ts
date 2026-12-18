/**
 * 管家「看见团队」事件桥（设计 §3.1 对话面唯一 / 阶段 A W3）。
 *
 * 团队运行态与交付事实只经团队专属事件流 `/ws/agent-teams/{teamId}` 广播，
 * 与管家全局流 `/ws/events` 是两条独立通道——管家悬浮窗天然收不到团队动态。
 * 本模块是**并列第二事件源**：不改 butlerStore（信箱本体仍是 butler_notice
 * 投影），只在渲染层与信箱流水合并，保证「团队状态回流管家」不引入双写。
 *
 * 连接管理：tick 拉团队列表取 `running` 集合，diff 建/拆团队 WS；60s 兜底
 * 轮询补偿「团队在两次 tick 之间才启动」的漏连窗口。引用计数与
 * butlerStore.initGlobalEvents 同构（同一 Webview 内多组件共用）。
 *
 * 只消费三类语义事件：`TeamStatus`（状态迁移）/ `team_deliverables`（交付）/
 * `team_system_notice`（协调面系统提示）。成员逐字产出（`team_member_message`
 * 等）一律丢弃——那是团队详情界面的内容，灌进管家信箱只会淹没真正的信号。
 */

import { create } from "zustand";

import { agentTeamsApi } from "../api/agentTeams";
import { connectTeamEvents, type EventConnection } from "../events";
import type { ButlerInboxItem } from "../types/butler";

/** 团队摘要上限（与 butlerStore 信箱上限同口径，渲染合并后仍是这一条数）。 */
export const BRIDGE_MAX = 50;

/** 兜底轮询间隔：补偿两次 tick 之间新启动的团队（漏连窗口）。 */
const FALLBACK_POLL_MS = 60_000;

/** 拉取团队列表的页大小（只需 running 集合，取一页足够）。 */
const LIST_LIMIT = 100;

/** 团队动态类别：状态迁移 / 交付物 / 协调面系统提示。 */
export type TeamBridgeKind = "status" | "deliverables" | "system";

/** 团队动态摘要（信箱中与 ButlerInboxItem 并列渲染）。 */
export interface TeamBridgeSummary {
  /** 去重 id（teamId + kind + ts + title；同内容重复事件自然去重）。 */
  id: string;
  teamId: string;
  teamName: string;
  kind: TeamBridgeKind;
  title: string;
  body: string;
  /** 毫秒时间戳字符串（与 ButlerInboxItem.ts 同口径）。 */
  ts: string;
}

/** 桥状态：摘要流水 + 各团队最近一次已通报状态（同状态重复事件去重）。 */
export interface TeamBridgeState {
  summaries: TeamBridgeSummary[];
  statuses: Record<string, string>;
}

/** 空桥状态（首次 tick 前的起始态）。 */
export const EMPTY_BRIDGE_STATE: TeamBridgeState = { summaries: [], statuses: {} };

/** 一次团队事件的归一输入（已从 WS Event 中拆出，便于纯函数测试）。 */
export interface TeamNoticeInput {
  teamId: string;
  teamName: string;
  /** `SessionEvent::Notice.kind` 原值。 */
  kind: string;
  /** `Notice.text`——后端把载荷序列化成 JSON 字符串放在这里。 */
  text: string;
  /** 事件到达时间（毫秒字符串）。 */
  ts: string;
}

/** 后端状态值 → 中文标题后缀（未知状态不通报）。 */
const STATUS_TITLE: Record<string, string> = {
  running: "开始运行",
  paused: "已暂停",
  stopped: "已停止",
  finished: "已完成",
  finished_with_errors: "异常结束",
};

/** 宽松 JSON 解析（载荷异常一律视为无内容，不抛错污染事件循环）。 */
function parsePayload(text: string): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(text);
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

/** 取字符串字段（非字符串/缺失返回空串）。 */
function str(payload: Record<string, unknown>, key: string): string {
  const v = payload[key];
  return typeof v === "string" ? v : "";
}

/** 构建一条摘要（不合法/不需要通报的事件返回 null）。 */
function buildSummary(input: TeamNoticeInput): TeamBridgeSummary | null {
  const payload = parsePayload(input.text);
  const base = {
    teamId: input.teamId,
    teamName:
      input.teamName ||
      str(payload, "name") ||
      input.teamId,
    ts: input.ts,
  };
  switch (input.kind) {
    case "TeamStatus": {
      const status = str(payload, "status");
      const suffix = STATUS_TITLE[status];
      if (!suffix) return null;
      const turn = typeof payload.turn === "number" ? payload.turn : null;
      return {
        id: `${input.teamId}:status:${input.ts}:${status}`,
        ...base,
        kind: "status",
        title: `${base.teamName} ${suffix}`,
        body: turn && turn > 0 ? `第 ${turn} 轮` : "",
      };
    }
    case "team_deliverables": {
      const files = Array.isArray(payload.files) ? payload.files : [];
      const paths = files
        .map((f) => {
          if (typeof f === "string") return f;
          if (f && typeof f === "object") {
            const obj = f as Record<string, unknown>;
            return str(obj, "display") || str(obj, "path");
          }
          return "";
        })
        .filter((p) => p.length > 0);
      const name = str(payload, "name") || base.teamName;
      return {
        id: `${input.teamId}:deliverables:${input.ts}:${name}:${paths.length}`,
        ...base,
        kind: "deliverables",
        title: `${name} 交付了 ${paths.length} 个文件`,
        body: paths.slice(0, 3).join("\n"),
      };
    }
    case "team_system_notice": {
      const text = str(payload, "text");
      if (!text) return null;
      return {
        id: `${input.teamId}:system:${input.ts}:${text}`,
        ...base,
        kind: "system",
        title: `${base.teamName} 系统提示`,
        body: text,
      };
    }
    default:
      // 成员逐字产出 / 成员引擎事件 / 重同步信号：不进管家信箱。
      return null;
  }
}

/**
 * 应用一条团队事件（纯函数）：返回新的桥状态。
 *
 * 状态类事件按「每团队最近一次已通报状态」去重——`TeamStatus{running}` 每轮
 * 都会重播（进度 + 活跃成员刷新），不去重会把管家信箱刷满「开始运行」。
 */
export function applyTeamNotice(
  state: TeamBridgeState,
  input: TeamNoticeInput,
): TeamBridgeState {
  const summary = buildSummary(input);
  if (!summary) return state;
  if (summary.kind === "status") {
    const payload = parsePayload(input.text);
    const status = str(payload, "status");
    if (state.statuses[input.teamId] === status) return state;
    return {
      summaries: [summary, ...state.summaries].slice(0, BRIDGE_MAX),
      statuses: { ...state.statuses, [input.teamId]: status },
    };
  }
  if (state.summaries.some((s) => s.id === summary.id)) return state;
  return {
    summaries: [summary, ...state.summaries].slice(0, BRIDGE_MAX),
    statuses: state.statuses,
  };
}

/** 信箱流水与团队动态的合并条目（渲染层按 kind 分流）。 */
export type ButlerFeedEntry =
  | { kind: "notice"; id: string; ts: string; notice: ButlerInboxItem }
  | { kind: "team"; id: string; ts: string; team: TeamBridgeSummary };

/** 条目时间戳比较值（毫秒字符串优先，退化到 Date 解析；无法解析视为 0）。 */
const tsMs = (ts: string): number => {
  const ms = Number(ts);
  if (Number.isFinite(ms) && ms > 0) return ms;
  const parsed = new Date(ts).getTime();
  return Number.isNaN(parsed) ? 0 : parsed;
};

/**
 * 合并两路事件源为单一倒序流水（纯函数）。
 *
 * 只做渲染层合并：信箱本体未被改写，团队动态也不落 butlerStore——两路各有
 * 自己的权威来源（butler_notice 日志 / 团队协调面日志），合并仅服务于展示。
 */
export function mergeInbox(
  inbox: ButlerInboxItem[],
  summaries: TeamBridgeSummary[],
  max = BRIDGE_MAX,
): ButlerFeedEntry[] {
  const merged: ButlerFeedEntry[] = [
    ...inbox.map((n) => ({ kind: "notice" as const, id: `notice:${n.id}`, ts: n.ts, notice: n })),
    ...summaries.map((s) => ({ kind: "team" as const, id: `team:${s.id}`, ts: s.ts, team: s })),
  ];
  merged.sort((a, b) => tsMs(b.ts) - tsMs(a.ts));
  return merged.slice(0, max);
}

/** 桥 store（面板存活期单调累积；关闭释放连接，不清流水）。 */
interface TeamBridgeStore extends TeamBridgeState {
  /** 追加一条团队事件（事件回调的落点）。 */
  push: (input: TeamNoticeInput) => void;
  /** 丢弃一条摘要（用户手动清除）。 */
  dismiss: (id: string) => void;
  /** 清空流水与状态记忆。 */
  clear: () => void;
  /** 建立连接管理（引用计数），返回释放函数。 */
  start: () => () => void;
  /** 立即重扫一次团队列表（新建/删除团队后主动刷新）。 */
  refresh: () => Promise<void>;
}

/** 已建立的团队事件连接（teamId → 句柄）。 */
const conns = new Map<string, EventConnection>();
/** teamId → 展示名（连接期缓存，团队停止后事件仍可读名）。 */
const teamNames = new Map<string, string>();
/** 连接管理引用计数（悬浮窗 + 主窗口管家视图共用）。 */
let refs = 0;
let pollTimer: number | null = null;
let ticking = false;

/** 取当前激活工作空间的 running 团队，diff 建/拆连接。 */
async function tick(): Promise<void> {
  if (ticking) return;
  ticking = true;
  try {
    const { teams } = await agentTeamsApi.list(0, LIST_LIMIT);
    const running = new Map<string, string>();
    for (const t of teams) {
      if (t.status !== "running") continue;
      running.set(t.id, t.name);
      teamNames.set(t.id, t.name);
    }
    for (const [teamId, name] of running) {
      if (conns.has(teamId)) continue;
      conns.set(
        teamId,
        connectTeamEvents(teamId, {
          onEvent: (event) => {
            if (event.type !== "notice") return;
            useTeamBridgeStore.getState().push({
              teamId,
              teamName: teamNames.get(teamId) ?? name,
              kind: event.kind,
              text: event.text,
              ts: String(Date.now()),
            });
          },
        }),
      );
    }
    // 拆：已不在 running 集合的团队（终态事件已在关闭前到达）。
    for (const [teamId, conn] of [...conns]) {
      if (running.has(teamId)) continue;
      conn.close();
      conns.delete(teamId);
    }
  } catch (err) {
    // 边车未就绪/瞬时失败：静默等下一 tick（不清已有连接与流水）。
    console.debug("[butler] 团队事件桥扫描失败:", err);
  } finally {
    ticking = false;
  }
}

/** 释放全部连接（引用计数归零时）。 */
function releaseAll(): void {
  for (const conn of conns.values()) conn.close();
  conns.clear();
  teamNames.clear();
}

export const useTeamBridgeStore = create<TeamBridgeStore>((set) => ({
  ...EMPTY_BRIDGE_STATE,

  push: (input) =>
    set((s) => {
      const next = applyTeamNotice(s, input);
      return next === s ? s : { summaries: next.summaries, statuses: next.statuses };
    }),

  dismiss: (id) => set((s) => ({ summaries: s.summaries.filter((x) => x.id !== id) })),

  clear: () => set({ summaries: [], statuses: {} }),

  start: () => {
    refs += 1;
    if (pollTimer == null) {
      void tick();
      pollTimer = window.setInterval(() => void tick(), FALLBACK_POLL_MS);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      refs = Math.max(0, refs - 1);
      if (refs > 0) return;
      if (pollTimer != null) {
        window.clearInterval(pollTimer);
        pollTimer = null;
      }
      releaseAll();
    };
  },

  refresh: tick,
}));
