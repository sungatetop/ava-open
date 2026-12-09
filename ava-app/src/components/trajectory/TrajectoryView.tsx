/**
 * 会话事件轨迹视图（对齐 deepseek harness web 的轨迹账本 ledger）。
 * 结构与 dsh web 一致（基准：ava/docs/design/dsh-web-trajectory-design-spec.md）：
 *  - sticky 工具栏：耗时切换 / 轮次全折叠 / 调用全折叠 / 搜索框（TrajectoryToolbar）；
 *  - 交互式总览时间线：44px 泳道标签列 + 50px plot，3 泳道（TrajectoryTimeline）；
 *  - 账本主体：轮头 + 组头（36px）+ 行（30px）+ 调用摘要（20px），虚拟化（TrajectoryLedger）；
 *  - 右侧详情面板：Tab 按 kind 矩阵生成（TrajectoryDetailPanel）；
 *  - 底部分页 + 页码（每页 20 轮）。
 * 本文件只做状态编排与布局装配；数据推导在 ./layout.ts，子视图各自独立。
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowLeft, GitBranch, PanelLeftClose, PanelLeftOpen, Wrench } from "lucide-react";
import { motion } from "framer-motion";
import { useChatStore } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import { groupTurns } from "../chat/worklog/util";
import {
  buildLedgerItems,
  buildTimelineSpans,
  buildTurnGroups,
  buildTurnRows,
  type RowModel,
  type TurnMeta,
} from "./layout";
import { TrajectoryToolbar } from "./TrajectoryToolbar";
import { TrajectoryTimeline } from "./TrajectoryTimeline";
import { TrajectoryLedger } from "./TrajectoryLedger";
import { TrajectoryDetailPanel } from "./TrajectoryDetailPanel";
import { Tooltip } from "../common/Tooltip";

/** 轨迹视图入参（与对话视图共享侧边栏控制；routes.tsx 透传）。 */
interface TrajectoryViewProps {
  isSidebarCollapsed?: boolean;
  onToggleSidebar?: () => void;
}

/** 每页轮次数（对齐 dsh HISTORY_PAGE_NODES 的分页粒度）。 */
const TURNS_PER_PAGE = 20;

/** 详情面板宽度范围（拖拽 280–720px，缺省 clamp(320px, 38%, 440px)）。 */
const PANEL_MIN = 280;
const PANEL_MAX = 720;
/** 键盘调宽步进（对齐 dsh DETAILS_STEP）。 */
const PANEL_STEP = 16;

export function TrajectoryView({ isSidebarCollapsed, onToggleSidebar }: TrajectoryViewProps) {
  const messages = useChatStore((s) => s.messages);
  const currentSessionId = useChatStore((s) => s.currentSessionId);
  const sessions = useChatStore((s) => s.sessions);
  const hasMoreOlder = useChatStore((s) => s.hasMoreOlder);
  const loadingOlder = useChatStore((s) => s.loadingOlder);
  const loadOlderMessages = useChatStore((s) => s.loadOlderMessages);
  const setCurrentView = useAppViewStore((s) => s.setCurrentView);
  const jumpToTurn = useAppViewStore((s) => s.jumpToTurn);

  // 轨迹内独立分页：底部页码（第 page 页，每页 TURNS_PER_PAGE 轮）。
  const [page, setPage] = useState(1);
  // 工具栏折叠三态（对齐 dsh：轮次 / 调用 / 单组，互不干扰）。
  const [collapseTurns, setCollapseTurns] = useState(false);
  const [collapseCalls, setCollapseCalls] = useState(false);
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(new Set());
  // 时间线投影：默认等宽序列（对齐 dsh 默认 sequence），可切实际时长。
  const [actualDuration, setActualDuration] = useState(false);
  // 耗时列：默认相对偏移，可切墙钟时刻。
  const [actualTime, setActualTime] = useState(false);
  // 搜索：按关键词过滤事件行（命中行保持，未命中行降级）。
  const [searchQuery, setSearchQuery] = useState("");
  // 详情面板：当前选中的行。
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  // 详情面板宽度（拖拽可调）。
  const [panelWidth, setPanelWidth] = useState<number | null>(null);
  // 拖拽状态。
  const dragStateRef = useRef<{ startX: number; startWidth: number } | null>(null);
  // 账本滚动容器（虚拟化 getScrollElement 与聚焦定位共用）。
  const ledgerRef = useRef<HTMLDivElement>(null);

  const sessionTitle = sessions.find((s) => s.id === currentSessionId)?.title || "新对话";

  const turns = useMemo(() => groupTurns(messages.filter((m) => m.steerState !== "queued")), [messages]);

  // 只渲染当前页的轮次（最新一页在底部，页码向上翻页查看更早轮次）。
  const totalPages = Math.max(1, Math.ceil(turns.length / TURNS_PER_PAGE));
  const safePage = Math.min(page, totalPages);
  const shownTurns = turns.slice(Math.max(0, turns.length - safePage * TURNS_PER_PAGE), turns.length - (safePage - 1) * TURNS_PER_PAGE);

  // 每轮构建行集（含时间投影）与组集（message / step N）。
  const turnMetas = useMemo(
    () =>
      shownTurns.map((turn) => {
        const index = turns.indexOf(turn);
        const rows = buildTurnRows(turn, index);
        return { turn, index, rows, groups: buildTurnGroups(rows, index) } satisfies TurnMeta;
      }),
    [shownTurns, turns]
  );

  // 搜索命中行 key 集（未命中行降级 opacity 0.14）：按空白切词，全部词命中才算匹配。
  // null = 未搜索（不降级）；空 Set = 有搜索词但零命中（全部降级）。
  const dimmedKeys = useMemo<Set<string> | null>(() => {
    const terms = searchQuery.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (terms.length === 0) return null;
    const hit = new Set<string>();
    for (const meta of turnMetas) {
      for (const r of meta.rows) {
        const hay = [
          r.text,
          r.message.content ?? "",
          r.message.thinking ?? "",
          r.message.toolName ?? "",
          r.message.toolArgs ? JSON.stringify(r.message.toolArgs) : "",
        ]
          .join(" ")
          .toLowerCase();
        if (terms.every((t) => hay.includes(t))) hit.add(r.key);
      }
    }
    return hit;
  }, [turnMetas, searchQuery]);

  const toggleGroup = (key: string) => {
    setCollapsedGroups((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  // 扁平账本条目（虚拟化输入）：轮头 / 组头 / 行 / 摘要 / 空态，高度固定。
  const ledgerItems = useMemo(
    () => buildLedgerItems(turnMetas, { collapseTurns, collapseTools: collapseCalls, collapsedGroups }),
    [turnMetas, collapseTurns, collapseCalls, collapsedGroups],
  );

  // 虚拟化：行数超阈值才启用（对齐 dsh：>100 行或仍有更早历史）。
  const virtualEnabled = ledgerItems.length > 100 || hasMoreOlder;

  // 时间线 span 投影：sequence（等宽连续，默认）/ timed（真实时长）。
  const timelineModel = useMemo(() => buildTimelineSpans(turnMetas, actualDuration ? "timed" : "sequence"), [turnMetas, actualDuration]);

  // 当前选中行。
  const selectedRow = useMemo(() => {
    if (!selectedKey) return null;
    for (const meta of turnMetas) {
      const found = meta.rows.find((r) => r.key === selectedKey);
      if (found) return found;
    }
    return null;
  }, [selectedKey, turnMetas]);

  const totalTurns = turns.length;
  const totalTools = turns.reduce(
    (acc, t) => acc + t.blocks.filter((b) => b.kind === "tool").length,
    0,
  );

  // 翻到第 1 页（最早一页）时，若后端仍有更早历史则按需拉取。
  useEffect(() => {
    if (safePage === totalPages && hasMoreOlder && !loadingOlder) {
      void loadOlderMessages();
    }
  }, [safePage, totalPages, hasMoreOlder, loadingOlder, loadOlderMessages]);

  // 详情面板左缘拖拽（监听器在 mousedown 时挂载，mouseup 后移除）。
  const startPanelDrag = (e: React.MouseEvent<HTMLDivElement>) => {
    const el = e.currentTarget.parentElement;
    dragStateRef.current = { startX: e.clientX, startWidth: el?.offsetWidth ?? 320 };
    setPanelWidth(el?.offsetWidth ?? 320);
    const onMove = (ev: MouseEvent) => {
      const st = dragStateRef.current;
      if (!st) return;
      const w = st.startWidth + (st.startX - ev.clientX);
      setPanelWidth(Math.min(PANEL_MAX, Math.max(PANEL_MIN, w)));
    };
    const onUp = () => {
      dragStateRef.current = null;
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  // 键盘调宽（对齐 dsh：←→ 步进 16px，双击复位居中）。
  const onPanelKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    e.preventDefault();
    const el = e.currentTarget.parentElement;
    const base = panelWidth ?? el?.offsetWidth ?? 320;
    const delta = e.key === "ArrowLeft" ? PANEL_STEP : -PANEL_STEP;
    setPanelWidth(Math.min(PANEL_MAX, Math.max(PANEL_MIN, base + delta)));
  };

  // 聚焦时间线 span → 滚动到对应行（沿账本顺序定位）。
  const focusRow = (key: string) => {
    const el = ledgerRef.current?.querySelector(`[data-row-key="${key}"]`);
    el?.scrollIntoView({ behavior: "smooth", block: "center" });
    setSelectedKey(key);
  };

  return (
    <motion.div
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      className="flex h-full flex-col overflow-hidden bg-[var(--color-bg-app)] theme-transition"
    >
      {/* 头部 */}
      <header className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--color-border-default)] px-5">
        <div className="flex min-w-0 items-center gap-2">
          {onToggleSidebar && (
            <Tooltip content={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"} side="bottom">
              <button
                onClick={onToggleSidebar}
                aria-label={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"}
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                {isSidebarCollapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeftClose className="h-4 w-4" />}
              </button>
            </Tooltip>
          )}
          <Tooltip content="返回对话" side="bottom">
            <button
              onClick={() => setCurrentView("chat")}
              aria-label="返回对话"
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <ArrowLeft className="h-4 w-4" />
            </button>
          </Tooltip>
          <GitBranch className="h-4 w-4 shrink-0 text-[var(--color-text-primary)]" />
          <span className="max-w-[220px] truncate text-sm font-semibold text-[var(--color-text-primary)]">
            {sessionTitle}
          </span>
          <span className="shrink-0 text-12 text-[var(--color-text-tertiary)]">· 运行轨迹</span>
        </div>

        {/* 统计 */}
        <div className="flex items-center gap-3">
          <span className="flex items-center gap-1 text-12 text-[var(--color-text-secondary)]">
            <GitBranch size={13} /> {totalTurns} 轮
          </span>
          <span className="flex items-center gap-1 text-12 text-[var(--color-text-secondary)]">
            <Wrench size={13} /> {totalTools} 工具
          </span>
        </div>
      </header>

      <TrajectoryToolbar
        actualDuration={actualDuration}
        onToggleDuration={() => setActualDuration((v) => !v)}
        actualTime={actualTime}
        onToggleTime={() => setActualTime((v) => !v)}
        collapseTurns={collapseTurns}
        onToggleTurns={() => setCollapseTurns((v) => !v)}
        collapseCalls={collapseCalls}
        onToggleCalls={() => setCollapseCalls((v) => !v)}
        searchQuery={searchQuery}
        onSearchChange={setSearchQuery}
      />

      {/* 账本区 */}
      <div className="min-h-0 flex-1 overflow-hidden">
        {turns.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-[var(--color-text-tertiary)]">
            <GitBranch className="h-10 w-10 opacity-40" />
            <p className="text-13">当前会话暂无轨迹记录</p>
            <p className="text-12">切换到对话开始提问后，这里将展示完整的会话事件轨迹。</p>
          </div>
        ) : (
          <div className="flex h-full">
            {/* 左侧账本表 */}
            <div className="flex min-w-0 flex-1 flex-col">
              {timelineModel.spans.length > 0 && (
                <TrajectoryTimeline
                  spans={timelineModel.spans}
                  boundaries={timelineModel.boundaries}
                  dimmedKeys={dimmedKeys}
                  selectedKey={selectedKey}
                  onSpanClick={focusRow}
                />
              )}
              <TrajectoryLedger
                items={ledgerItems}
                virtualEnabled={virtualEnabled}
                scrollRef={ledgerRef}
                collapsedGroups={collapsedGroups}
                onToggleGroup={toggleGroup}
                selectedKey={selectedKey}
                onSelectRow={(r: RowModel) => setSelectedKey(r.key)}
                dimmedKeys={dimmedKeys}
                timeMode={actualTime ? "clock" : "duration"}
                onJumpTurn={jumpToTurn}
                searchQuery={searchQuery}
                totalPages={totalPages}
                safePage={safePage}
                onPageChange={setPage}
                loadingOlder={loadingOlder}
              />
            </div>

            {/* 右侧详情面板：clamp(320px, 38%, 440px) + 左缘拖拽 280–720px */}
            {selectedRow && (
              <div
                className="relative shrink-0"
                style={{
                  width: panelWidth ?? "clamp(320px, 38%, 440px)",
                  maxWidth: "calc(100% - 280px)",
                }}
              >
                {/* 左缘拖拽把手（鼠标拖拽 + 键盘 ←→ 调宽 + 双击复位） */}
                <Tooltip
                  content="拖拽调整宽度（←→ 微调，双击复位）"
                  variant="multiline"
                  side="left"
                  wrapperClassName="absolute left-0 top-0 z-20 block h-full w-1"
                >
                  <div
                    role="separator"
                    aria-orientation="vertical"
                    aria-label="调整详情面板宽度"
                    tabIndex={0}
                    className="h-full w-full cursor-col-resize transition-colors hover:bg-[var(--color-accent)] focus-visible:bg-[var(--color-accent)] focus-visible:outline-none"
                    onMouseDown={startPanelDrag}
                    onKeyDown={onPanelKeyDown}
                    onDoubleClick={() => setPanelWidth(null)}
                  />
                </Tooltip>
                <TrajectoryDetailPanel
                  message={selectedRow.message}
                  kind={selectedRow.kind}
                  onClose={() => setSelectedKey(null)}
                />
              </div>
            )}
          </div>
        )}
      </div>
    </motion.div>
  );
}
