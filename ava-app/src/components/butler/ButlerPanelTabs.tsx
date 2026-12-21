/**
 * 管家面板 tab 内容（从 ButlerWindow 拆分）：聊天记录检索 tab 与通知信箱 tab。
 * 对话 tab（ButlerConversation）与窗口壳（悬浮球 / 状态条）仍留在 ButlerWindow。
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { useButlerStore } from "../../store/butlerStore";
import {
  mergeInbox,
  useTeamBridgeStore,
  type TeamBridgeKind,
  type TeamBridgeSummary,
} from "../../store/butlerTeamBridge";
import type {
  ButlerConversationEntry,
  ButlerInboxItem,
} from "../../types/butler";
import { butlerApi } from "../../api/butler";
import {
  LEVEL_CLASS,
  entrySummary,
  focusWorkerSession,
  formatDay,
  formatTime,
  tsDate,
} from "./ButlerConversation";
import { openTeamDetail } from "./butlerActions";
import { ButlerDispatchSheet } from "./ButlerDispatchSheet";
import { Tooltip } from "../common/Tooltip";

/** 团队动态类别徽标（与通知的 L2/L3/L4 并列，避免两路事件源视觉混淆）。 */
const TEAM_KIND_LABEL: Record<TeamBridgeKind, string> = {
  status: "团队",
  deliverables: "交付",
  system: "协作",
};

const TEAM_KIND_COLOR: Record<TeamBridgeKind, string> = {
  status: "var(--color-info)",
  deliverables: "var(--color-success)",
  system: "var(--color-text-secondary)",
};

function InboxRow({ item }: { item: ButlerInboxItem }) {
  const color = LEVEL_CLASS[item.level] ?? LEVEL_CLASS.L2;
  return (
    <Tooltip content={item.body} variant="multiline" wrapperClassName="block w-full">
      <div
        role="button"
        tabIndex={0}
        onClick={() => void focusWorkerSession(item.sessionId)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void focusWorkerSession(item.sessionId);
        }}
        className="w-full cursor-pointer rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
      >
        <div className="flex items-center gap-1.5">
          <span
            className="rounded px-1 text-10 font-semibold"
            style={{ color, border: `1px solid ${color}` }}
          >
            {item.level}
          </span>
          <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-primary)]">
            {item.title}
          </span>
          {item.sessionId ? (
            <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">转到会话 →</span>
          ) : null}
        </div>
      </div>
    </Tooltip>
  );
}

/**
 * 聊天记录 tab（微信式）：关键词检索（300ms 防抖走后端全量检索端点）+
 * 日期分组结果列表；点击行展开全文，关联会话的条目可跳转 worker 会话。
 */
export function HistoryTab() {
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<ButlerConversationEntry[] | null>(null);
  const [total, setTotal] = useState(0);
  const [searching, setSearching] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  // 防抖检索：空输入清空结果；非空 300ms 后请求后端检索端点。
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setResults(null);
      setTotal(0);
      return;
    }
    if (timerRef.current != null) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      setSearching(true);
      void (async () => {
        try {
          const dto = await butlerApi.searchConversation(q);
          setResults(dto.entries);
          setTotal(dto.total);
        } catch (err) {
          console.error("[butler] 聊天记录检索失败:", err);
        } finally {
          setSearching(false);
        }
      })();
    }, 300);
    return () => {
      if (timerRef.current != null) window.clearTimeout(timerRef.current);
    };
  }, [query]);

  // 日期分组（时间正序结果按天切分，微信式居中日期分隔行）。
  const grouped = useMemo(() => {
    if (!results) return [];
    const out: { day: string | null; items: ButlerConversationEntry[] }[] = [];
    for (const e of results) {
      const d = tsDate(e.ts);
      const day = d ? formatDay(d) : null;
      const last = out[out.length - 1];
      if (last && last.day === day) last.items.push(e);
      else out.push({ day, items: [e] });
    }
    return out;
  }, [results]);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* 检索框（微信式常驻顶部） */}
      <div className="shrink-0 border-b border-[var(--color-border-default)] px-2.5 py-1.5">
        <input
          className="w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] px-2 py-1 text-12 outline-none focus:border-[var(--color-border-focus)]"
          placeholder="搜索聊天记录"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {results && query.trim() ? (
          <div className="mt-1 text-10 text-[var(--color-text-tertiary)]">
            {searching ? "搜索中…" : `共 ${total} 条记录${total > results.length ? "（显示最近部分）" : ""}`}
          </div>
        ) : null}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-2.5 py-2">
        {!results ? (
          <div className="mt-8 text-center text-11 leading-relaxed text-[var(--color-text-tertiary)]">
            输入关键词检索与管家的全部聊天记录
          </div>
        ) : results.length === 0 ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            {searching ? "搜索中…" : "未找到相关聊天记录"}
          </div>
        ) : (
          grouped.map(({ day, items }) => (
            <div key={day ?? "unknown"}>
              {day ? (
                <div className="py-1 text-center text-10 text-[var(--color-text-tertiary)]">
                  {day}
                </div>
              ) : null}
              {items.map((e) => {
                const d = tsDate(e.ts);
                const expanded = expandedId === e.id;
                return (
                  <div
                    key={e.id}
                    role="button"
                    tabIndex={0}
                    onClick={() => setExpandedId(expanded ? null : e.id)}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter") setExpandedId(expanded ? null : e.id);
                    }}
                    className="cursor-pointer rounded-md px-2 py-1.5 hover:bg-[var(--color-bg-hover)]"
                  >
                    <div className="flex items-center gap-1.5">
                      <span
                        className={`shrink-0 rounded px-1 text-10 font-semibold ${
                          e.role === "user"
                            ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "bg-[var(--color-bg-tertiary)] text-[var(--color-text-secondary)]"
                        }`}
                      >
                        {e.role === "user" ? "我" : "管家"}
                      </span>
                      <span
                        className={`min-w-0 flex-1 text-12 text-[var(--color-text-primary)] ${
                          expanded ? "whitespace-pre-wrap break-words" : "truncate"
                        }`}
                      >
                        {expanded ? entrySummary(e) : entrySummary(e).slice(0, 60)}
                      </span>
                      {d ? (
                        <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">
                          {formatTime(d)}
                        </span>
                      ) : null}
                    </div>
                    {expanded && e.session_id ? (
                      <button
                        type="button"
                        className="mt-1 text-11 text-[var(--color-accent)]"
                        onClick={(ev) => {
                          ev.stopPropagation();
                          void focusWorkerSession(e.session_id ?? null);
                        }}
                      >
                        转到会话 →
                      </button>
                    ) : null}
                  </div>
                );
              })}
            </div>
          ))
        )}
      </div>
    </div>
  );
}

/**
 * 团队动态行（W3 事件桥投影）：状态迁移 / 交付物 / 协调面系统提示。
 * 点击跳主窗口团队详情——团队是团队，不是 worker 会话，动作必须区分。
 */
function TeamRow({ item }: { item: TeamBridgeSummary }) {
  return (
    <Tooltip content={item.body} variant="multiline" wrapperClassName="block w-full">
      <div
        role="button"
        tabIndex={0}
        onClick={() => void openTeamDetail(item.teamId)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void openTeamDetail(item.teamId);
        }}
        className="w-full cursor-pointer rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
      >
        <div className="flex items-center gap-1.5">
          <span
            className="rounded px-1 text-10 font-semibold"
            style={{
              color: TEAM_KIND_COLOR[item.kind],
              border: `1px solid ${TEAM_KIND_COLOR[item.kind]}`,
            }}
          >
            {TEAM_KIND_LABEL[item.kind]}
          </span>
          <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-primary)]">
            {item.title}
          </span>
          <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">打开团队 →</span>
        </div>
      </div>
    </Tooltip>
  );
}

/**
 * 通知信箱 tab：系统通报列表 + 团队动态（并列第二事件源）+ 本地关键词过滤 + 清空。
 *
 * 两路事件源在此**只在渲染层合并**（`mergeInbox`）：butler_notice 仍是信箱本体，
 * 团队动态不落 butlerStore，避免一条事实两处写。
 */
export function InboxTab({ inbox }: { inbox: ButlerInboxItem[] }) {
  const summaries = useTeamBridgeStore((s) => s.summaries);
  const [query, setQuery] = useState("");
  // W2 派活面板：入口常驻（空态也要能派活给已有团队）。
  const [dispatchOpen, setDispatchOpen] = useState(false);
  const q = query.trim().toLowerCase();
  const feed = useMemo(() => {
    const merged = mergeInbox(inbox, summaries);
    if (!q) return merged;
    return merged.filter((e) =>
      (e.kind === "notice" ? [e.notice.title, e.notice.body] : [e.team.title, e.team.body])
        .join("\n")
        .toLowerCase()
        .includes(q),
    );
  }, [inbox, summaries, q]);
  const empty = inbox.length === 0 && summaries.length === 0;
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-[var(--color-border-default)] px-2.5 py-1.5">
        <input
          className="min-w-0 flex-1 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] px-2 py-1 text-12 outline-none focus:border-[var(--color-border-focus)]"
          placeholder="搜索通知"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {empty ? null : (
          <button
            type="button"
            className="shrink-0 text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            onClick={() => {
              useButlerStore.getState().clearInbox();
              useTeamBridgeStore.getState().clear();
            }}
          >
            清空
          </button>
        )}
        <button
          type="button"
          className="shrink-0 rounded-sm border border-[var(--color-border-default)] px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
          onClick={() => setDispatchOpen(true)}
        >
          给团队派活
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-1.5 py-1">
        {empty ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            暂无通知
          </div>
        ) : feed.length === 0 ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            未找到匹配通知
          </div>
        ) : (
          feed.map((e) =>
            e.kind === "notice" ? (
              <InboxRow key={e.id} item={e.notice} />
            ) : (
              <TeamRow key={e.id} item={e.team} />
            ),
          )
        )}
      </div>
      <ButlerDispatchSheet isOpen={dispatchOpen} onClose={() => setDispatchOpen(false)} />
    </div>
  );
}
