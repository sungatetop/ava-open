// 轨迹账本行组件：单行（kind 图标 + 内容 + 耗时）、请求边界圆点、调用折叠摘要行。
import { formatRelSeconds, rowTimeText } from "./layout";
import { KIND_STYLE, toolArgsText, toolResultPreview } from "./kindStyle";
import { Tooltip } from "../common/Tooltip";
import type { RowModel } from "./layout";

/** 调用折叠摘要：20px 摘要行（对齐 dsh groupDescription：跨度 + 工具直方图）。 */
export function CallSummaryRow({
  rows,
  onSelect,
}: {
  rows: RowModel[];
  onSelect: (r: RowModel) => void;
}) {
  const toolRows = rows.filter((r) => r.kind === "tool");
  if (toolRows.length === 0) return null;
  const hist = new Map<string, number>();
  for (const r of toolRows) {
    const name = r.message.toolName || "tool";
    hist.set(name, (hist.get(name) ?? 0) + 1);
  }
  // 跨度 = 工具序列首尾 startMs 差（不依赖 endMs——endMs 是固定 1s 显示刻度）。
  const start = toolRows[0].startMs ?? 0;
  const end = toolRows[toolRows.length - 1].startMs ?? start;
  const spanSec = Math.max(0, (end - start) / 1000);
  const parts = [...hist.entries()].map(([name, n]) => (n > 1 ? `${name}×${n}` : name));

  return (
    <Tooltip content="查看调用详情" side="top" wrapperClassName="block">
      <div
        className="flex h-[20px] cursor-pointer items-center gap-2 border-b border-[var(--color-border-subtle)] px-2 transition-colors hover:bg-[var(--color-bg-hover)]"
        onClick={() => onSelect(toolRows[0])}
      >
        <span className="w-[26px] shrink-0" />
        <span className="shrink-0 font-mono text-10 text-[var(--color-text-tertiary)]">
          {formatRelSeconds(spanSec)}
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-10 text-[var(--color-text-secondary)]">
          {parts.join(" · ")}
        </span>
      </div>
    </Tooltip>
  );
}

/** 请求边界圆点（16px 控制 + 5px 圆点，hover 展开「请求 #N」标签）。 */
export function RequestBoundaryDot({ index }: { index: number }) {
  return (
    <Tooltip content={`请求 #${index}`} side="top">
      <span className="group/dot flex h-4 w-4 shrink-0 cursor-default items-center justify-center">
        <span className="h-[5px] w-[5px] rounded-full bg-[var(--tone-blue)] transition-transform group-hover/dot:scale-150" />
      </span>
    </Tooltip>
  );
}

/** 单行账本：kind 图标 + 内容（工具行追加 JSON 参数 → 结果）+ 耗时列，点击可选中查看详情。 */
export function LedgerRow({
  row,
  timeText,
  selected,
  dimmed,
  onSelect,
}: {
  row: RowModel;
  timeText: string | null;
  selected: boolean;
  dimmed: boolean;
  onSelect: () => void;
}) {
  const meta = KIND_STYLE[row.kind];
  const Icon = meta.icon;
  const isTool = row.kind === "tool";
  const result = isTool ? toolResultPreview(row.message.content) : "";
  const args = isTool ? toolArgsText(row.message) : "";
  const isError = row.message.toolStatus === "error";

  return (
    <div
      data-row-key={row.key}
      className={`group flex h-[30px] items-center gap-2 border-b border-[var(--color-border-subtle)] px-2 transition-colors hover:bg-[var(--color-bg-hover)] ${
        selected ? "bg-[var(--color-bg-active)]" : ""
      } ${dimmed ? "opacity-[0.14]" : ""}`}
      onClick={onSelect}
    >
      <span className={`flex h-[19px] shrink-0 items-center ${meta.cls}`}>
        <Icon size={13} />
      </span>
      <span className="min-w-0 flex-1 truncate text-12 leading-[30px] text-[var(--color-text-primary)]">
        <span className="break-words">{row.text}</span>
        {isTool && args && (
          <span className="ml-2 font-mono text-[var(--color-text-secondary)]">{args}</span>
        )}
        {isTool && result && (
          <span className={isError ? "text-[var(--color-error)]" : "text-[var(--color-text-secondary)]"}>
            <span className="mx-2 text-[var(--color-text-tertiary)]">→</span>
            <span className="font-mono">{result}</span>
          </span>
        )}
      </span>
      {timeText && (
        <span className="w-16 shrink-0 text-right font-mono text-11 text-[var(--color-text-tertiary)] tabular-nums">
          {timeText}
        </span>
      )}
    </div>
  );
}

/** 单行账本条目（含请求边界圆点）。 */
export function LedgerRowItem({
  row,
  timeMode,
  selectedKey,
  dimmedKeys,
  onSelectRow,
}: {
  row: RowModel;
  timeMode: "duration" | "clock";
  selectedKey: string | null;
  dimmedKeys: Set<string> | null;
  onSelectRow: (r: RowModel) => void;
}) {
  const inner = (
    <LedgerRow
      row={row}
      timeText={rowTimeText(row, timeMode)}
      selected={selectedKey === row.key}
      dimmed={dimmedKeys != null && !dimmedKeys.has(row.key)}
      onSelect={() => onSelectRow(row)}
    />
  );
  // 请求边界圆点：user 行（回退语义）与带 stepIndex 的 assistant 行（真实请求）都挂。
  if (row.requestIndex == null) return inner;
  return (
    <div className="flex items-center">
      <RequestBoundaryDot index={row.requestIndex} />
      <div className="min-w-0 flex-1">{inner}</div>
    </div>
  );
}
