// 轨迹总览时间线（对齐 dsh TrajectoryTimeline）：
// 44px 泳道标签列 + 50px plot，3 泳道（输入/模型/工具）；
// 滚轮缩放（锚点保持）+ 右键平移 + 左键拖选范围 + 单击聚焦 + 双击复位 + Escape 清除；
// 边缘自动平移、选区最小宽居中扩展、缩放下界、500ms tooltip。
import { useEffect, useRef, useState } from "react";
import { formatRelSeconds, type TimelineSpan } from "./layout";
import { KIND_STYLE } from "./kindStyle";

/** 滚轮缩放倍率（对齐 dsh：Math.exp(deltaY * 0.0015)，锚点保持）。 */
const TIMELINE_ZOOM_RATE = 0.0015;
/** 点击 vs 拖拽阈值 px（对齐 dsh MINIMUM_DRAG_PX）。 */
const TIMELINE_MIN_DRAG_PX = 3;
/** 边缘自动平移区宽占比（对齐 dsh EDGE_PAN_ZONE_FRACTION）。 */
const EDGE_PAN_ZONE_FRACTION = 0.08;
/** 边缘自动平移每步进占比（对齐 dsh EDGE_PAN_STEP_FRACTION）。 */
const EDGE_PAN_STEP_FRACTION = 0.025;
/** 边缘自动平移区宽上限 px（对齐 dsh MAXIMUM_EDGE_PAN_PX）。 */
const MAX_EDGE_PAN_PX = 32;
/** 边缘自动平移强度下限（对齐 dsh Math.max(0.2, strength)）。 */
const EDGE_PAN_MIN_STRENGTH = 0.2;
/** tooltip 延迟 ms（对齐 dsh TIMELINE_TOOLTIP_DELAY_MS）。 */
const TIMELINE_TOOLTIP_DELAY_MS = 500;
/** 缩放下界单元数（对齐 dsh timed 模式 20 单元）。 */
const TIMELINE_MIN_ZOOM_UNITS = 20;

function clamp01(v: number): number {
  return Math.min(1, Math.max(0, v));
}

/** 毫秒时刻 → `HH:MM:SS.mmm`（对齐 dsh tooltip 时间格式）。 */
function formatClockMs(ms: number): string {
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  const mmm = String(d.getMilliseconds()).padStart(3, "0");
  return `${hh}:${mm}:${ss}.${mmm}`;
}

/** 泳道标签（对齐 dsh LaneLabels：输入/模型/工具 三条右对齐标签）。
 *  top 4/18/32 与 span 几何（top = lane*14 + 4，高 8px → 道中心 lane*14+8）对齐。 */
function LaneLabels() {
  return (
    <div className="relative h-full border-r border-[var(--color-border-subtle)]" aria-hidden>
      {["输入", "模型", "工具"].map((label, lane) => (
        <span
          key={label}
          className="absolute right-1.5 flex h-2 items-center justify-end text-10 leading-none text-[var(--color-text-tertiary)]"
          style={{ top: lane * 14 + 4 }}
        >
          {label}
        </span>
      ))}
    </div>
  );
}

export function TrajectoryTimeline({
  spans,
  boundaries,
  dimmedKeys,
  selectedKey,
  onSpanClick,
}: {
  spans: TimelineSpan[];
  /** 每轮首事件的分数位置（轮次边界竖线）。 */
  boundaries: number[];
  dimmedKeys: Set<string> | null;
  /** 账本当前选中行 key：对应 span 高亮描边（对齐 dsh data-current）。 */
  selectedKey: string | null;
  onSpanClick: (key: string) => void;
}) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  // 视窗（缩放/平移）：null = 全域 [0,1]。
  const [viewport, setViewport] = useState<{ start: number; end: number } | null>(null);
  // 拖选：draft 拖拽中预览，range 已提交（范围外 span 降级）。
  const [draft, setDraft] = useState<{ start: number; end: number } | null>(null);
  const [range, setRange] = useState<{ start: number; end: number } | null>(null);
  const [hover, setHover] = useState<number | null>(null);
  // tooltip：延迟 500ms 后展示（对齐 dsh），内容为 kind + 起止时刻 + 耗时。
  const [tip, setTip] = useState<{ key: string; x: number } | null>(null);
  const tipTimerRef = useRef<number | null>(null);
  const panRef = useRef<{ pointerId: number; anchorX: number; anchorStart: number | null; moved: boolean } | null>(null);
  const dragRef = useRef<{ pointerId: number; anchor: number; anchorX: number } | null>(null);

  const vp = viewport ?? { start: 0, end: 1 };
  const vpDur = Math.max(1e-9, vp.end - vp.start);

  // 缩放下界：单元 = 全域 / span 数，下界 = min(20 单元, 全域)。
  const minViewport = Math.min(1, TIMELINE_MIN_ZOOM_UNITS / Math.max(1, spans.length));
  // 选区最小宽（对齐 dsh minimumSelectionDuration = fullDuration / spans.length）。
  const minSelection = Math.min(1, 1 / Math.max(1, spans.length));

  // 滚轮缩放：以指针为锚点保持，倍率 exp(deltaY * 0.0015)，视窗范围 [minViewport, 1]，放满即复位全域。
  useEffect(() => {
    const root = trackRef.current;
    if (!root) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = root.getBoundingClientRect();
      const anchor = clamp01((e.clientX - rect.left) / Math.max(1, rect.width));
      setViewport((cur) => {
        const base = cur ?? { start: 0, end: 1 };
        const dur = Math.max(1e-9, base.end - base.start);
        const nextDur = Math.min(1, Math.max(minViewport, dur * Math.exp(e.deltaY * TIMELINE_ZOOM_RATE)));
        if (nextDur >= 0.999) return null;
        const anchorTime = base.start + anchor * dur;
        const nextStart = Math.min(Math.max(anchorTime - anchor * nextDur, 0), 1 - nextDur);
        return { start: nextStart, end: nextStart + nextDur };
      });
    };
    root.addEventListener("wheel", onWheel, { passive: false });
    return () => root.removeEventListener("wheel", onWheel);
  }, [minViewport]);

  // tooltip 定时器清理。
  useEffect(
    () => () => {
      if (tipTimerRef.current != null) window.clearTimeout(tipTimerRef.current);
    },
    [],
  );

  const fractionAt = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return clamp01((e.clientX - rect.left) / Math.max(1, rect.width));
  };

  const spanKeyAt = (e: React.PointerEvent<HTMLDivElement>): string | null =>
    e.target instanceof HTMLElement
      ? (e.target.closest<HTMLElement>("[data-span-key]")?.dataset.spanKey ?? null)
      : null;

  const nearestSpan = (f: number): TimelineSpan | null => {
    let best: TimelineSpan | null = null;
    let bestDist = Infinity;
    for (const s of spans) {
      const d = f < s.left ? s.left - f : f > s.left + s.width ? f - (s.left + s.width) : 0;
      if (d < bestDist) {
        bestDist = d;
        best = s;
      }
    }
    return best;
  };

  /** 选区最小宽兜底：不足则围绕中心扩展（对齐 dsh centeredRange）。 */
  const centeredRange = (center: number, width: number): { start: number; end: number } => {
    const half = width / 2;
    const start = Math.min(Math.max(center - half, 0), Math.max(0, 1 - width));
    return { start, end: start + width };
  };

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button === 2) {
      // 右键：平移（仅缩放后可平移）；原地点击清除选区（对齐 dsh）。
      panRef.current = { pointerId: e.pointerId, anchorX: e.clientX, anchorStart: viewport ? viewport.start : null, moved: false };
      e.currentTarget.setPointerCapture?.(e.pointerId);
      return;
    }
    if (e.button !== 0) return;
    const f = fractionAt(e);
    dragRef.current = { pointerId: e.pointerId, anchor: f, anchorX: e.clientX };
    setDraft({ start: f, end: f });
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    setHover(fractionAt(e));
    const pan = panRef.current;
    if (pan && pan.pointerId === e.pointerId) {
      if (Math.abs(e.clientX - pan.anchorX) >= TIMELINE_MIN_DRAG_PX) pan.moved = true;
      if (pan.anchorStart == null) return;
      const dur = vp.end - vp.start;
      const delta = (e.clientX - pan.anchorX) / Math.max(1, e.currentTarget.getBoundingClientRect().width);
      const nextStart = Math.min(Math.max(pan.anchorStart - delta * dur, 0), 1 - dur);
      setViewport({ start: nextStart, end: nextStart + dur });
      return;
    }
    const drag = dragRef.current;
    if (drag && drag.pointerId === e.pointerId) {
      // 边缘自动平移（对齐 dsh）：拖到视窗左右边缘区时按强度推进视窗，再按新视窗换算选区。
      let vpStart = vp.start;
      if (viewport) {
        const rect = e.currentTarget.getBoundingClientRect();
        const localX = e.clientX - rect.left;
        const edgeWidth = Math.min(MAX_EDGE_PAN_PX, Math.max(1, rect.width * EDGE_PAN_ZONE_FRACTION));
        const direction = localX < edgeWidth ? -1 : localX > rect.width - edgeWidth ? 1 : 0;
        if (direction !== 0) {
          const edgeDistance = direction < 0 ? edgeWidth - localX : localX - (rect.width - edgeWidth);
          const strength = clamp01(edgeDistance / edgeWidth);
          const desiredStart = vp.start + direction * vpDur * EDGE_PAN_STEP_FRACTION * Math.max(EDGE_PAN_MIN_STRENGTH, strength);
          vpStart = Math.min(Math.max(desiredStart, 0), 1 - vpDur);
          if (vpStart !== vp.start) setViewport({ start: vpStart, end: vpStart + vpDur });
        }
      }
      const rect = e.currentTarget.getBoundingClientRect();
      const f = clamp01((e.clientX - rect.left) / Math.max(1, rect.width));
      const point = vpStart + f * vpDur;
      setDraft({ start: Math.min(drag.anchor, point), end: Math.max(drag.anchor, point) });
    }
  };

  const onPointerEnd = (e: React.PointerEvent<HTMLDivElement>) => {
    const pan = panRef.current;
    if (pan && pan.pointerId === e.pointerId) {
      const moved = pan.moved || Math.abs(e.clientX - pan.anchorX) >= TIMELINE_MIN_DRAG_PX;
      panRef.current = null;
      if (!moved) setRange(null);
      return;
    }
    const drag = dragRef.current;
    if (drag && drag.pointerId === e.pointerId) {
      const f = fractionAt(e);
      const point = vp.start + f * vpDur;
      const sel = { start: Math.min(drag.anchor, point), end: Math.max(drag.anchor, point) };
      dragRef.current = null;
      setDraft(null);
      if (Math.abs(e.clientX - drag.anchorX) < TIMELINE_MIN_DRAG_PX) {
        // 点击：命中 span 直接聚焦；空白处聚焦最近 span（dsh onRecordFocus）。
        const key = spanKeyAt(e);
        const hit = (key ? spans.find((s) => s.key === key) : null) ?? nearestSpan(sel.start);
        if (hit) onSpanClick(hit.key);
        setRange(null);
        return;
      }
      // 选区最小宽兜底：不足则围绕中心扩展（对齐 dsh）。
      setRange(sel.end - sel.start < minSelection ? centeredRange((sel.start + sel.end) / 2, minSelection) : sel);
    }
  };

  const onPointerCancel = () => {
    panRef.current = null;
    dragRef.current = null;
    setDraft(null);
    setHover(null);
    setTip(null);
  };

  // 视窗内可见 span（区间裁剪 + 归一化投影）；拖选范围外的 span 降级 opacity 0.2。
  const visible: (TimelineSpan & { excluded: boolean })[] = [];
  for (const s of spans) {
    const a = Math.max(s.left, vp.start);
    const b = Math.min(s.left + s.width, vp.end);
    if (b <= a) continue;
    visible.push({
      ...s,
      left: (a - vp.start) / vpDur,
      width: (b - a) / vpDur,
      excluded: range != null && !(s.left + s.width >= range.start && s.left <= range.end),
    });
  }

  const sel = draft ?? range;
  const tipSpan = tip ? spans.find((s) => s.key === tip.key) ?? null : null;
  // 视窗内的轮次边界（全域分数 → 视窗局部分数）。
  const visibleBoundaries = boundaries
    .map((b) => (b - vp.start) / vpDur)
    .filter((bf) => bf >= 0 && bf <= 1);

  return (
    <div className="grid shrink-0 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)]" style={{ gridTemplateColumns: "44px minmax(0,1fr)", height: 50 }}>
      <LaneLabels />
      <div
        ref={trackRef}
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            setRange(null);
            setDraft(null);
          }
        }}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerEnd}
        onPointerCancel={onPointerCancel}
        onPointerLeave={() => {
          if (!panRef.current && !dragRef.current) {
            setHover(null);
            setTip(null);
            if (tipTimerRef.current != null) window.clearTimeout(tipTimerRef.current);
          }
        }}
        onDoubleClick={(e) => {
          e.preventDefault();
          setViewport(null);
          setRange(null);
        }}
        onContextMenu={(e) => e.preventDefault()}
        className={`relative h-full touch-none select-none outline-none ${viewport ? "cursor-grab" : "cursor-crosshair"}`}
      >
        {/* 轮次边界竖线（对齐 dsh turnBoundary：0.5px 分隔线）。 */}
        {visibleBoundaries.map((bf, i) => (
          <div key={`b${i}`} aria-hidden className="pointer-events-none absolute inset-y-0 w-px bg-[var(--color-border-default)]" style={{ left: `${bf * 100}%` }} />
        ))}
        {sel && (
          <div
            aria-hidden
            className="pointer-events-none absolute inset-y-0 border-x border-[var(--color-accent)]"
            style={{ left: `${sel.start * 100}%`, width: `${(sel.end - sel.start) * 100}%`, background: "color-mix(in srgb, var(--color-accent) 16%, transparent)" }}
          />
        )}
        {hover != null && !draft && (
          <div aria-hidden className="pointer-events-none absolute inset-y-0 w-px bg-[var(--color-border-strong)]" style={{ left: `${hover * 100}%` }} />
        )}
        {visible.map((s) => (
          <div
            key={s.key}
            data-span-key={s.key}
            className={`absolute h-2 min-w-[2px] rounded-xs transition-opacity ${s.excluded ? "opacity-20" : ""} ${dimmedKeys != null && !dimmedKeys.has(s.key) ? "opacity-[0.14]" : ""} ${
              // 错误染色优先（对齐 dsh data-error：红色覆盖 kind 色）。
              s.isError
                ? "bg-[var(--color-error)]"
                : s.kind === "tool" || s.kind === "retry" || s.kind === "calls"
                  ? "bg-[var(--tone-amber)]"
                  : s.kind === "assistant" || s.kind === "thinking" || s.kind === "compacted"
                    ? "bg-[var(--tone-violet)]"
                    : "bg-[var(--tone-blue)]"
            } ${
              // hover 白描边 + 账本选中联动描边（对齐 dsh data-hovered / data-current）。
              s.key === selectedKey
                ? "z-10 ring-1 ring-[var(--color-accent)] ring-offset-1 ring-offset-[var(--color-bg-panel)]"
                : "hover:z-10 hover:ring-1 hover:ring-[var(--color-border-strong)]"
            }`}
            style={{ left: `${s.left * 100}%`, width: `calc(${s.width * 100}% - 1px)`, top: s.lane * 14 + 4 }}
            onPointerEnter={(e) => {
              // tooltip 延迟 500ms（对齐 dsh）：避免扫过时闪烁。
              if (tipTimerRef.current != null) window.clearTimeout(tipTimerRef.current);
              const rect = e.currentTarget.getBoundingClientRect();
              const parentRect = e.currentTarget.parentElement?.getBoundingClientRect();
              const x = parentRect ? rect.left - parentRect.left + rect.width / 2 : 0;
              tipTimerRef.current = window.setTimeout(() => setTip({ key: s.key, x }), TIMELINE_TOOLTIP_DELAY_MS);
            }}
            onPointerLeave={() => {
              if (tipTimerRef.current != null) window.clearTimeout(tipTimerRef.current);
              setTip(null);
            }}
          />
        ))}
        {tipSpan && tip && (
          <div
            role="tooltip"
            className="pointer-events-none absolute z-20 -translate-x-1/2 whitespace-nowrap rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-1.5 py-1 font-mono text-10 text-[var(--color-text-secondary)] shadow-sm"
            style={{ left: tip.x, top: 2 }}
          >
            <span className="text-[var(--color-text-primary)]">{KIND_STYLE[tipSpan.kind].label}</span>
            <span className="mx-1 text-[var(--color-text-tertiary)]">·</span>
            {formatClockMs(tipSpan.startMs)} → {formatClockMs(tipSpan.endMs)}
            <span className="mx-1 text-[var(--color-text-tertiary)]">·</span>
            {formatRelSeconds((tipSpan.endMs - tipSpan.startMs) / 1000)}
          </div>
        )}
      </div>
    </div>
  );
}
