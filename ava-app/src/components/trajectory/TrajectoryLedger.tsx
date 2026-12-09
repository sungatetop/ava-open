// 轨迹账本主体（对齐 dsh TrajectoryTable）：
// 轮头（sticky）+ 组头（36px）+ 行（30px）+ 调用摘要（20px），
// 扁平条目经 useVirtualizer 虚拟化（>100 行或仍有更早历史时启用，overscan 12）。
import { useEffect } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Bot, ChevronDown, ChevronLeft, ChevronRight, Clock, Loader2 } from "lucide-react";
import { turnDurationText } from "../chat/worklog/util";
import { LEDGER_ITEM_HEIGHT, type GroupModel, type LedgerItem, type RowModel, type TurnMeta } from "./layout";
import { CallSummaryRow, LedgerRowItem } from "./LedgerRow";
import { Tooltip } from "../common/Tooltip";

/** 轮头（sticky）：第 N 轮 + 智能体 + 耗时，点击跳转对话。 */
function TurnHeader({ meta, onJump }: { meta: TurnMeta; onJump: (i: number) => void }) {
  const duration = turnDurationText(meta.turn);
  const agentName = meta.turn.user?.agentName ?? "Ava";
  return (
    <Tooltip content="跳转到对话对应轮次" side="top" wrapperClassName="block w-full sticky top-0 z-10">
      <button
        type="button"
        onClick={() => onJump(meta.index)}
        className="group flex h-[30px] w-full items-center gap-2 rounded-md bg-[var(--color-bg-app)] px-2 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <span className="flex h-[19px] shrink-0 items-center rounded-xs bg-[var(--color-bg-hover)] px-[5px] text-10 font-semibold text-[var(--color-text-secondary)]">
          <Bot size={11} className="mr-1 text-[var(--color-accent)]" />
          第 {meta.index + 1} 轮
        </span>
        <span className="truncate text-12 font-medium text-[var(--color-text-secondary)]">{agentName}</span>
        {duration && (
          <span className="flex shrink-0 items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
            <Clock size={11} />
            {duration}
          </span>
        )}
        <span className="ml-auto shrink-0 text-11 text-[var(--color-text-tertiary)] opacity-0 transition-opacity group-hover:opacity-100">
          跳转到对话
        </span>
      </button>
    </Tooltip>
  );
}

/** 组头（对齐 dsh TrajectoryGroupHeader）：36px，标题 + 灰色 description + 折叠箭头。 */
function GroupHeader({
  group,
  collapsed,
  onToggle,
}: {
  group: GroupModel;
  collapsed: boolean;
  onToggle: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onToggle}
      aria-expanded={!collapsed}
      className="group/gh flex h-9 w-full items-center gap-2 border-b border-[var(--color-border-subtle)] px-2 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
    >
      <span className="flex h-[19px] w-[13px] shrink-0 items-center justify-center text-[var(--color-text-tertiary)]">
        {collapsed ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
      </span>
      <span className="shrink-0 text-11 font-medium text-[var(--color-text-secondary)]">{group.title}</span>
      {group.description && (
        <span className="min-w-0 flex-1 truncate font-mono text-10 text-[var(--color-text-tertiary)]">
          {group.description}
        </span>
      )}
      <span className="ml-auto shrink-0 text-10 text-[var(--color-text-tertiary)] tabular-nums">
        {group.rows.length}
      </span>
    </button>
  );
}

export function TrajectoryLedger({
  items,
  virtualEnabled,
  scrollRef,
  collapsedGroups,
  onToggleGroup,
  selectedKey,
  onSelectRow,
  dimmedKeys,
  timeMode,
  onJumpTurn,
  searchQuery,
  totalPages,
  safePage,
  onPageChange,
  loadingOlder,
}: {
  items: LedgerItem[];
  virtualEnabled: boolean;
  scrollRef: React.RefObject<HTMLDivElement | null>;
  collapsedGroups: Set<string>;
  onToggleGroup: (key: string) => void;
  selectedKey: string | null;
  onSelectRow: (r: RowModel) => void;
  dimmedKeys: Set<string> | null;
  timeMode: "duration" | "clock";
  onJumpTurn: (i: number) => void;
  searchQuery: string;
  totalPages: number;
  safePage: number;
  onPageChange: (p: number) => void;
  loadingOlder: boolean;
}) {
  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: (i) => LEDGER_ITEM_HEIGHT[items[i]?.type ?? "row"],
    overscan: 12,
    enabled: virtualEnabled,
  });

  // 翻页后滚回顶部。
  useEffect(() => {
    scrollRef.current?.scrollTo({ top: 0 });
  }, [safePage, scrollRef]);

  const renderItem = (item: LedgerItem) => {
    switch (item.type) {
      case "turn":
        return <TurnHeader meta={item.meta} onJump={onJumpTurn} />;
      case "group":
        return (
          <GroupHeader
            group={item.group}
            collapsed={collapsedGroups.has(item.group.key)}
            onToggle={() => onToggleGroup(item.group.key)}
          />
        );
      case "row":
        return (
          <LedgerRowItem
            row={item.row}
            timeMode={timeMode}
            selectedKey={selectedKey}
            dimmedKeys={dimmedKeys}
            onSelectRow={onSelectRow}
          />
        );
      case "summary":
        return <CallSummaryRow rows={item.rows} onSelect={onSelectRow} />;
      case "empty":
        return (
          <div className="h-[30px] px-2 text-12 leading-[30px] text-[var(--color-text-tertiary)]">
            （无可见事件）
          </div>
        );
    }
  };

  return (
    <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
      <div className="mx-auto max-w-3xl">
        {items.length === 0 && searchQuery.trim() ? (
          <div className="py-8 text-center text-12 text-[var(--color-text-tertiary)]">
            未找到与「{searchQuery.trim()}」匹配的轨迹
          </div>
        ) : virtualEnabled ? (
          // 虚拟化：仅渲染视窗内条目（overscan 12），容器高度由固定行高累加得出。
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {virtualizer.getVirtualItems().map((vi) => {
              const item = items[vi.index];
              if (!item) return null;
              return (
                <div
                  key={item.key}
                  data-index={vi.index}
                  style={{ position: "absolute", top: 0, left: 0, width: "100%", transform: `translateY(${vi.start}px)` }}
                >
                  {renderItem(item)}
                </div>
              );
            })}
          </div>
        ) : (
          <div className="flex flex-col">
            {items.map((item) => (
              <div key={item.key}>{renderItem(item)}</div>
            ))}
          </div>
        )}
      </div>

      {/* 底部分页 + 页码（对齐 dsh 分页语义） */}
      {totalPages > 1 && (
        <div className="mt-3 flex shrink-0 items-center justify-center gap-1 pb-1">
          <Tooltip content="上一页" side="top">
            <button
              type="button"
              onClick={() => onPageChange(Math.max(1, safePage - 1))}
              disabled={safePage === 1}
              aria-label="上一页"
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
            >
              {loadingOlder ? <Loader2 size={12} className="animate-spin" /> : <ChevronLeft size={13} />}
            </button>
          </Tooltip>
          {Array.from({ length: totalPages }, (_, i) => i + 1).map((p) => (
            <Tooltip key={p} content={`第 ${p} 页`} side="top">
              <button
                type="button"
                onClick={() => onPageChange(p)}
                aria-label={`第 ${p} 页`}
                className={`flex h-7 min-w-7 items-center justify-center rounded-md px-1.5 text-12 transition-colors ${
                  p === safePage
                    ? "bg-[var(--color-accent)] text-[var(--color-text-on-accent)]"
                    : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                }`}
              >
                {p}
              </button>
            </Tooltip>
          ))}
          <Tooltip content="下一页" side="top">
            <button
              type="button"
              onClick={() => onPageChange(Math.min(totalPages, safePage + 1))}
              disabled={safePage === totalPages}
              aria-label="下一页"
              className="flex h-7 w-7 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
            >
              <ChevronRight size={13} />
            </button>
          </Tooltip>
        </div>
      )}
    </div>
  );
}
