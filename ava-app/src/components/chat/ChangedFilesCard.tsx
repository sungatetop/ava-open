// 本轮改动文件卡片：workspace_changes 事件驱动的轮尾卡片（对齐 dsh ChangedFiles）。
// 事件只发坐标（turn_uuid + seq），摘要经 changesApi 按需拉取。形态对齐 dsh：
// 单文件 = header-only 卡片（整卡即文件行）；多文件 = 标题 + 折叠列表（默认 4 行）。
// 行悬停 500ms 弹 diff 预览浮层，点击行内展开 unified diff（数据自带 hunks，
// 自绘渲染不引 Monaco）。过期兜底：摘要 404（容量淘汰 / 会话删除）→ 过期占位
// 不重试（Phase 4 持久化后 server 重启回灌，历史卡片仍可读）。
import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, FileDiff } from "lucide-react";
import { changesApi } from "../../api/changes";
import type {
  WorkspaceChangesSummary,
  WorkspaceChangedFile,
  WorkspaceFileDiff,
} from "../../types/changes";

/** 默认折叠展示的文件行数（对齐 dsh ChangedFiles 默认 4 行），其余收进「展开」。 */
const PREVIEW_COUNT = 4;
/** 单文件 diff 渲染行数上限：超过截断并提示（防超大 diff 一次性渲染卡顿）。 */
const MAX_RENDER_LINES = 2000;
/** 行悬停出 diff 预览浮层的延迟（对齐 dsh 500ms）。 */
const HOVER_PREVIEW_DELAY_MS = 500;

/** 摘要拉取：loading 静默；404 → expired 过期占位；其余错误静默隐藏（避免长留坏卡）。 */
type SummaryPhase = "loading" | "ready" | "expired";

/** 本轮改动文件卡片（轮结束呈现；无 seq / 无变更 / 拉取失败时自行隐藏）。 */
export function ChangedFilesCard({
  sessionId,
  seq,
}: {
  sessionId: string;
  seq: number | undefined;
}) {
  const [summary, setSummary] = useState<WorkspaceChangesSummary | null>(null);
  const [phase, setPhase] = useState<SummaryPhase>("loading");
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    if (seq == null) return;
    let cancelled = false;
    setSummary(null);
    setPhase("loading");
    changesApi
      .summary(sessionId, seq)
      .then((s) => {
        if (cancelled) return;
        setSummary(s);
        setPhase("ready");
      })
      .catch((err: Error & { status?: number }) => {
        if (cancelled) return;
        // 404 = 记录已淘汰 / 会话删除：过期占位，不重试。
        if (err.status === 404) setPhase("expired");
        // 其余错误保持 loading（静默隐藏），不留永久坏卡。
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, seq]);

  if (seq == null) return null;
  if (phase === "expired") return <ExpiredNotice />;
  if (phase === "loading" || !summary || summary.files.length === 0) return null;

  // 单文件：header-only 形态（对齐 dsh——无标题行，整卡即该文件行，支持
  // 悬停预览与点击展开）。
  if (summary.files.length === 1) {
    return (
      <div className="mt-2 p-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60 theme-transition">
        <ChangedFileRow sessionId={sessionId} seq={seq} file={summary.files[0]} index={0} />
      </div>
    );
  }

  const visible = expanded ? summary.files : summary.files.slice(0, PREVIEW_COUNT);
  const hiddenCount = summary.files.length - visible.length;

  return (
    <div className="mt-2 p-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60 theme-transition">
      {/* 多文件头部：图标 + 标题 + 数量徽章 + 全轮 ± 行数 */}
      <div className="flex items-center gap-2 px-0.5 pb-2">
        <span className="grid h-6 w-6 place-items-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
          <FileDiff size={14} />
        </span>
        <span className="text-[length:var(--wl-meta-size)] tracking-wide text-[var(--color-text-secondary)]">
          本轮改动文件
        </span>
        <span className="px-1.5 py-0.5 rounded bg-[var(--color-accent-subtle)] text-[var(--color-accent)] text-[length:var(--wl-meta-size)]">
          {summary.total}
        </span>
        <span className="flex-1 min-w-0 text-right text-[length:var(--wl-meta-size)]">
          <span className="text-[var(--tone-green)]">+{summary.added}</span>
          {" "}
          <span className="text-[var(--tone-red)]">−{summary.deleted}</span>
        </span>
      </div>

      {/* 文件行列表（默认前 PREVIEW_COUNT 项，可展开） */}
      <div className="flex flex-col">
        {visible.map((file, index) => (
          <ChangedFileRow key={file.path} sessionId={sessionId} seq={seq} file={file} index={index} />
        ))}
      </div>

      {/* 展开 / 收起（列表内折叠）与总数截断提示 */}
      {(hiddenCount > 0 || expanded) && (
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="mt-1 w-full px-1 py-1 rounded-md text-left text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
        >
          {expanded ? "收起" : `展开其余 ${hiddenCount} 个文件`}
        </button>
      )}
      {summary.total > summary.files.length && (
        <div className="px-1 pt-1 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          改动文件过多，仅展示前 {summary.files.length} 项（共 {summary.total} 项）
        </div>
      )}
    </div>
  );
}

/** 过期占位：摘要 404（容量淘汰 / 会话删除）后的常驻提示，不重试不隐藏。 */
function ExpiredNotice() {
  return (
    <div className="mt-2 p-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60 theme-transition">
      <div className="flex items-center gap-2 px-0.5">
        <span className="grid h-6 w-6 place-items-center rounded-md bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]">
          <FileDiff size={14} />
        </span>
        <span className="text-[length:var(--wl-meta-size)] text-[var(--color-text-secondary)]">
          本轮改动文件
        </span>
        <span className="text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          变更详情已过期（记录淘汰或会话删除）
        </span>
      </div>
    </div>
  );
}

/** 单文件行：悬停 500ms 弹 diff 预览浮层（对齐 dsh）；点击行内展开完整 diff。 */
function ChangedFileRow({
  sessionId,
  seq,
  file,
  index,
}: {
  sessionId: string;
  seq: number;
  file: WorkspaceChangedFile;
  /** 摘要 files[] 下标（diff 端点按 index 取文件）。 */
  index: number;
}) {
  const [open, setOpen] = useState(false);
  /** 悬停预览：undefined = 关闭 / null = 加载中 / 其余 = 已取到的 diff。 */
  const [preview, setPreview] = useState<WorkspaceFileDiff | null | undefined>(undefined);
  const hoverTimer = useRef<number | null>(null);

  // 卸载时清理悬停定时器（防卸载后 setState）。
  useEffect(() => () => stopHoverTimer(hoverTimer), []);

  const beginHover = () => {
    if (open || hoverTimer.current != null) return;
    hoverTimer.current = window.setTimeout(async () => {
      hoverTimer.current = null;
      setPreview(null);
      try {
        setPreview(await changesApi.fileDiff(sessionId, seq, index));
      } catch {
        // 取不到 diff 时静默不出浮层；下次悬停重试。
        setPreview(undefined);
      }
    }, HOVER_PREVIEW_DELAY_MS);
  };
  const endHover = () => {
    stopHoverTimer(hoverTimer);
    setPreview(undefined);
  };

  // P3.1 状态角标：modified 不显示（降噪）；renamed 悬停提示原路径。
  const statusBadge: { text: string; cls: string; title?: string } | null =
    file.status === "added"
      ? { text: "新增", cls: "bg-[var(--tone-green-subtle)] text-[var(--tone-green)]" }
      : file.status === "deleted"
        ? { text: "已删除", cls: "bg-[var(--tone-red-subtle)] text-[var(--tone-red)]" }
        : file.status === "renamed"
          ? { text: "改名", cls: "bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)]", title: file.old_path }
          : null;
  return (
    <div className="relative" onMouseEnter={beginHover} onMouseLeave={endHover}>
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full min-w-0 items-center gap-1.5 px-1 py-1 rounded-md text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <span className="shrink-0 grid h-5 w-5 place-items-center text-[var(--color-text-tertiary)]">
          {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        </span>
        {/* eslint-disable-next-line ava-style/no-native-title -- 截断路径悬浮展示完整路径 */}
        <span className="flex-1 min-w-0 truncate text-[length:var(--wl-meta-size)] text-[var(--color-text-secondary)]" title={file.path}>
          {file.display}
        </span>
        {statusBadge && (
          <span
            className={`shrink-0 px-1 rounded ${statusBadge.cls} text-[length:var(--wl-meta-size)]`}
            // eslint-disable-next-line ava-style/no-native-title -- 状态徽标悬浮说明
            title={statusBadge.title}
          >
            {statusBadge.text}
          </span>
        )}
        {file.binary && (
          <span className="shrink-0 px-1 rounded bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)] text-[length:var(--wl-meta-size)]">
            二进制
          </span>
        )}
        {file.oversized && (
          <span className="shrink-0 px-1 rounded bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)] text-[length:var(--wl-meta-size)]">
            过大
          </span>
        )}
        <span className="shrink-0 text-[length:var(--wl-meta-size)]">
          <span className="text-[var(--tone-green)]">+{file.added}</span>
          {" "}
          <span className="text-[var(--tone-red)]">−{file.deleted}</span>
        </span>
      </button>
      {/* 悬停预览浮层（已行内展开时隐藏，避免重复渲染） */}
      {preview !== undefined && !open && (
        <div className="absolute inset-x-1 top-full mt-1 z-20 max-h-72 overflow-auto rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-lg theme-transition">
          {preview ? (
            <DiffContent diff={preview} />
          ) : (
            <div className="px-2 py-1.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
              加载 diff…
            </div>
          )}
        </div>
      )}
      {open && <FileDiffView sessionId={sessionId} seq={seq} index={index} />}
    </div>
  );
}

function stopHoverTimer(hoverTimer: { current: number | null }) {
  if (hoverTimer.current != null) {
    window.clearTimeout(hoverTimer.current);
    hoverTimer.current = null;
  }
}

/** 行内 diff 视图：按需拉取逐文件 diff 并委托 DiffContent 渲染。 */
function FileDiffView({
  sessionId,
  seq,
  index,
}: {
  sessionId: string;
  seq: number;
  index: number;
}) {
  const [diff, setDiff] = useState<WorkspaceFileDiff | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setDiff(null);
    setFailed(false);
    changesApi
      .fileDiff(sessionId, seq, index)
      .then((d) => {
        if (!cancelled) setDiff(d);
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, seq, index]);

  if (failed) {
    return (
      <div className="mx-1 mb-1 px-2 py-1.5 rounded-md text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] bg-[var(--color-bg-hover)]">
        diff 加载失败
      </div>
    );
  }
  if (!diff) {
    return (
      <div className="mx-1 mb-1 px-2 py-1.5 rounded-md text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] bg-[var(--color-bg-hover)]">
        加载 diff…
      </div>
    );
  }
  return (
    <div className="mx-1 mb-1.5">
      <DiffContent diff={diff} />
    </div>
  );
}

/** diff 内容统一渲染（行内展开与悬停预览共用）：新删提示 + binary/oversized
 * 占位 + unified hunks 自绘。 */
function DiffContent({ diff }: { diff: WorkspaceFileDiff }) {
  if (diff.kind === "binary") {
    return <DiffPlaceholder text="二进制文件，不展示内容对比" />;
  }
  if (diff.kind === "oversized") {
    return <DiffPlaceholder text="文件过大（超过单文件上限），不展示内容对比" />;
  }

  // text：新文件 / 已删除提示 + hunks 逐段渲染（预算内截断）。
  const statusHint = !diff.before ? "新文件" : !diff.after ? "文件已删除" : null;
  return (
    <div className="rounded-md border border-[var(--color-border-default)] overflow-hidden bg-[var(--color-bg-panel)] theme-transition">
      {statusHint && (
        <div className="px-2 py-1 text-[length:var(--wl-meta-size)] text-[var(--tone-amber)] bg-[var(--tone-amber-subtle)]">
          {statusHint}
        </div>
      )}
      {diff.hunks.length === 0 ? (
        <div className="px-2 py-1.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          无内容变更（如纯改名 / 权限变化）
        </div>
      ) : (
        <HunksView hunks={diff.hunks} />
      )}
    </div>
  );
}

function DiffPlaceholder({ text }: { text: string }) {
  return (
    <div className="px-2 py-1.5 rounded-md border border-[var(--color-border-default)] text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] bg-[var(--color-bg-panel)] theme-transition">
      {text}
    </div>
  );
}

/** unified hunks 自绘渲染：超出 MAX_RENDER_LINES 预算的段体截断并提示。 */
function HunksView({ hunks }: { hunks: { old_start: number; new_start: number; lines: string[] }[] }) {
  let budget = MAX_RENDER_LINES;
  let truncated = false;
  const rendered = hunks.map((hunk, hi) => {
    if (truncated || budget <= 0) {
      truncated = true;
      return null;
    }
    let lines = hunk.lines;
    if (lines.length > budget) {
      lines = lines.slice(0, budget);
      truncated = true;
    }
    budget -= lines.length;
    return (
      <div key={hi}>
        <div className="px-2 py-0.5 font-mono text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] bg-[var(--color-bg-hover)]">
          {`@@ -${hunk.old_start} +${hunk.new_start} @@`}
        </div>
        {lines.map((line, li) => {
          const prefix = line.charAt(0);
          const tone =
            prefix === "+"
              ? "bg-[var(--tone-green-subtle)] text-[var(--tone-green)]"
              : prefix === "-"
                ? "bg-[var(--tone-red-subtle)] text-[var(--tone-red)]"
                : "text-[var(--color-text-secondary)]";
          return (
            <div key={li} className={`px-2 font-mono text-[length:var(--wl-meta-size)] leading-5 whitespace-pre-wrap break-all ${tone}`}>
              {line.length > 0 ? line : " "}
            </div>
          );
        })}
      </div>
    );
  });
  return (
    <div>
      {rendered}
      {truncated && (
        <div className="px-2 py-1 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] bg-[var(--color-bg-hover)]">
          diff 过大，仅展示前 {MAX_RENDER_LINES} 行
        </div>
      )}
    </div>
  );
}
