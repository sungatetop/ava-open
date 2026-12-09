/**
 * 管家工作台（Canvas 的常驻标签页）：最近任务 + 产物。
 *
 * 第二版语义（对齐原型 `butler-workbench-v2-prototype.html`）：
 * - 只有两个列表：最近任务（运行中 + 已结算，按派发时间倒序）与产物
 *   （Present 宣告的交付坐标）；不再放统计格与待处理列表（待处理走 L4 对话卡）。
 * - 点会话 → `openSessionInCanvas`：在同一个 Canvas 里开 chat 标签（复用
 *   CanvasChatView，绑定 `{sessionId}`），主区总管家不被替换。
 * - 点产物 → `openFilePath`：在同一个 Canvas 里开文件预览（复用 Canvas 预览）。
 *
 * 数据源：台账投影（`GET /v1/butler/roster`）+ 运行态真值
 * （`GET /v1/sessions/running`）。台账只是缓存投影（设计 D4），所以「运行中」
 * 一律以 runningIds 为准；台账不可用时退回纯运行态视图，不伪造标题与摘要。
 *
 * 轮询 5s（标签页挂载期间），不新开 WebSocket。
 */

import { useEffect } from "react";

import type { ButlerWorker } from "../../api/butler";
import { useButlerStore } from "../../store/butlerStore";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import type { ButlerPresentedFile } from "../../types/butler";
import { Tooltip } from "../common/Tooltip";

/** 工作台轮询间隔（台账 + 运行态）。 */
const REFRESH_MS = 5000;

/** 最近会话最多展示条数（超出截断，工作台是值守视图不是会话管理器）。 */
const RECENT_MAX = 6;

/** 时间戳转毫秒（兼容毫秒字符串与 ISO；无效返回 0）。 */
function tsMs(ts?: string | null): number {
  if (!ts) return 0;
  const n = Number(ts);
  if (Number.isFinite(n) && n > 0) return n;
  const parsed = new Date(ts).getTime();
  return Number.isNaN(parsed) ? 0 : parsed;
}

/** 已运行时长（派发时间至今；不足 1 分钟按「<1 分钟」）。 */
function elapsedLabel(createdAt: string): string {
  const ms = tsMs(createdAt);
  if (!ms) return "";
  const minutes = Math.floor(Math.max(0, Date.now() - ms) / 60_000);
  if (minutes < 1) return "<1 分钟";
  if (minutes < 60) return `${minutes} 分钟`;
  return `${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分`;
}

/** 文件名（路径末段）。 */
function fileName(path: string): string {
  if (!path) return "";
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
}

/** 扩展名徽标（截断到 4 字符，如 HTML / MD）。 */
function extLabel(path: string): string {
  const name = fileName(path);
  if (!name.includes(".")) return "FILE";
  return name.split(".").pop()!.toUpperCase().slice(0, 4);
}

/** 台账状态 → 中文短标签。 */
function statusLabel(status: ButlerWorker["status"], running: boolean): string {
  if (running) return "运行中";
  switch (status) {
    case "Running":
      return "运行中";
    case "Queued":
      return "排队";
    case "Provisioning":
      return "准备中";
    case "Failed":
      return "失败";
    case "Settled":
      return "已结算";
  }
}

/** 区块标题。 */
function SectionTitle({ label, count }: { label: string; count?: number }) {
  return (
    <div className="mb-1.5 flex items-center gap-1.5 px-0.5 text-10 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
      <span>{label}</span>
      {count !== undefined ? <span className="font-normal">{count}</span> : null}
    </div>
  );
}

/** 会话行：单行呈现（标题 + 状态/时长），点击在同一 Canvas 里打开该会话标签。 */
function SessionRow({
  worker,
  running,
  onOpen,
}: {
  worker: ButlerWorker;
  running: boolean;
  onOpen: () => void;
}) {
  const trailing = running ? elapsedLabel(worker.created_at) : statusLabel(worker.status, false);
  return (
    <Tooltip content={worker.title} variant="multiline" wrapperClassName="block w-full">
      <button
        type="button"
        onClick={onOpen}
        className="mb-0.5 flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
      >
        <span
          className={`size-1.5 shrink-0 rounded-full ${
            running ? "animate-pulse bg-[var(--color-accent)]" : "bg-[var(--color-text-tertiary)]"
          }`}
        />
        <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-primary)]">
          {worker.title || worker.session_id.slice(0, 8)}
        </span>
        <span className="shrink-0 text-10 tabular-nums text-[var(--color-text-tertiary)]">
          {trailing}
        </span>
      </button>
    </Tooltip>
  );
}

/** 产物行：单行呈现（扩展名 + 文件名），点击复用 Canvas 的文件预览打开。 */
function ArtifactRow({ item }: { item: ButlerPresentedFile }) {
  return (
    <Tooltip
      content={item.description ?? item.path}
      variant="multiline"
      wrapperClassName="block w-full"
    >
      <button
        type="button"
        onClick={() => useSessionArtifactStore.getState().openFilePath(item.path)}
        className="mb-0.5 flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[var(--color-accent)] hover:bg-[var(--color-bg-hover)]"
      >
        <span className="flex size-5 shrink-0 items-center justify-center rounded bg-[var(--color-bg-hover)] text-8 font-bold text-[var(--color-text-secondary)]">
          {extLabel(item.path)}
        </span>
        <span className="min-w-0 flex-1 truncate text-11">{fileName(item.path)}</span>
      </button>
    </Tooltip>
  );
}

export function ButlerWorkbench() {
  const roster = useButlerStore((s) => s.roster);
  const runningIds = useButlerStore((s) => s.runningIds);
  const sessionTitles = useButlerStore((s) => s.sessionTitles);
  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const presented = useButlerStore((s) => s.presented);

  // 挂载即拉一次，之后 5s 轮询（台账与运行态都会变化）。
  useEffect(() => {
    void useButlerStore.getState().refreshWorkbench();
    const timer = setInterval(() => void useButlerStore.getState().refreshWorkbench(), REFRESH_MS);
    return () => clearInterval(timer);
  }, []);

  const openWorker = (id: string, title?: string) =>
    useButlerStore.getState().openSessionInCanvas(id, title);

  const workers = (roster?.workers ?? []).filter((w) => w.session_id !== butlerSessionId);
  const running = workers.filter((w) => runningIds.includes(w.session_id));
  const settled = workers
    .filter((w) => w.status === "Settled")
    .sort((a, b) => tsMs(b.settled_at) - tsMs(a.settled_at));
  // 最近会话 = 运行中优先，其后按结算时间倒序；总量截断。
  const recent = [...running, ...settled].slice(0, RECENT_MAX);

  // 台账不可用时的兜底：只按运行态列会话（标题取会话列表），不伪造摘要。
  const fallbackRunning =
    roster === null ? runningIds.filter((id) => id !== butlerSessionId).slice(0, RECENT_MAX) : [];

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex h-8 shrink-0 items-center gap-2 border-b border-[var(--color-border-default)] px-3 text-10 text-[var(--color-text-tertiary)]">
        <span className="tabular-nums">
          {runningIds.filter((id) => id !== butlerSessionId).length} 运行中
        </span>
        <span className="ml-auto tabular-nums">产物 {presented.length}</span>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-2.5 py-2.5">
        <SectionTitle label="最近任务" count={recent.length} />
        {recent.length === 0 && fallbackRunning.length === 0 ? (
          <div className="px-2 py-4 text-center text-10 leading-relaxed text-[var(--color-text-tertiary)]">
            管家还没派发会话
          </div>
        ) : null}
        {recent.map((worker) => (
          <SessionRow
            key={worker.session_id}
            worker={worker}
            running={runningIds.includes(worker.session_id)}
            onOpen={() => openWorker(worker.session_id, worker.title)}
          />
        ))}
        {fallbackRunning.map((id) => (
          <button
            key={id}
            type="button"
            onClick={() => openWorker(id)}
            className="mb-1 flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
          >
            <span className="mt-1.5 size-1.5 shrink-0 animate-pulse rounded-full bg-[var(--color-accent)]" />
            <span className="min-w-0 flex-1">
              <span className="block truncate text-12 text-[var(--color-text-primary)]">
                {sessionTitles[id] || id.slice(0, 8)}
              </span>
              <span className="mt-0.5 block text-10 text-[var(--color-text-tertiary)]">运行中</span>
            </span>
          </button>
        ))}

        <div className="mt-4">
          <SectionTitle label="产物" count={presented.length} />
          {presented.length === 0 ? (
            <div className="px-2 py-4 text-center text-10 leading-relaxed text-[var(--color-text-tertiary)]">
              管家用 Present 宣告的交付物会汇总在这里
            </div>
          ) : (
            presented.slice(0, 12).map((item) => <ArtifactRow key={item.path} item={item} />)
          )}
        </div>
      </div>
    </div>
  );
}
