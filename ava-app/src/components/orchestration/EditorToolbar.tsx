// 编排编辑器顶部工具栏（从 OrchestrationView 纯移动拆出，P1-2 文件规模治理）：
// 侧边栏开关 / 返回 / 名称 / 发布徽标 / 历史 / 环境 / 导出 / run 摘要 / 进度 /
// 保存 / 发布 / 调用 / 撤销重做 / 停止·执行；回调 props 直传。

import {
  ChevronLeft,
  Download,
  History,
  Loader2,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Redo2,
  Rocket,
  Save,
  Square,
  Undo2,
  Variable,
  Zap,
} from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import { fmtDuration } from "../../utils/duration";
import type { GraphProgress, OrchestrationSession, RunState } from "../../types/orchestration";

interface EditorToolbarProps {
  isSidebarCollapsed?: boolean;
  onToggleSidebar?: () => void;
  onBack: () => void;
  sessionName: string;
  onSessionNameChange: (name: string) => void;
  session: OrchestrationSession | null;
  onOpenHistory: () => void;
  onOpenEnv: () => void;
  onExport: () => void;
  runState: RunState | null;
  runDur: number | null;
  progress: GraphProgress | null;
  progressPct: number;
  isRunning: boolean;
  onSave: () => void;
  publishing: boolean;
  onPublish: () => void;
  invoking: boolean;
  onInvoke: () => void;
  canUndo: boolean;
  canRedo: boolean;
  onUndo: () => void;
  onRedo: () => void;
  onStop: () => void;
  onRun: () => void;
}

export function EditorToolbar({
  isSidebarCollapsed,
  onToggleSidebar,
  onBack,
  sessionName,
  onSessionNameChange,
  session,
  onOpenHistory,
  onOpenEnv,
  onExport,
  runState,
  runDur,
  progress,
  progressPct,
  isRunning,
  onSave,
  publishing,
  onPublish,
  invoking,
  onInvoke,
  canUndo,
  canRedo,
  onUndo,
  onRedo,
  onStop,
  onRun,
}: EditorToolbarProps) {
  return (
    <header className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-3">
      <div className="flex items-center gap-2">
        {onToggleSidebar && (
          <Tooltip content={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"} side="bottom">
            <button
              onClick={onToggleSidebar}
              aria-label={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              {isSidebarCollapsed ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
            </button>
          </Tooltip>
        )}
        <Tooltip content="返回列表" side="bottom">
          <button
            onClick={onBack}
            aria-label="返回列表"
            className="inline-flex items-center gap-1 rounded-md px-2 py-1.5 text-13 font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <ChevronLeft size={15} />
            返回列表
          </button>
        </Tooltip>
        <div className="flex flex-col">
          <input
            value={sessionName}
            onChange={(e) => onSessionNameChange(e.target.value)}
            className="w-56 rounded border-none bg-transparent px-1 text-13 font-semibold text-[var(--color-text-primary)] outline-none transition-colors focus:bg-[var(--color-bg-hover)]"
          />
          <span className="px-1 text-11 text-[var(--color-text-tertiary)]">
            {session ? `ID: ${session.id.slice(0, 8)}` : "未保存草稿"}
          </span>
        </div>
      </div>

      <div className="flex items-center gap-2">
        {/* 发布版本徽标（已发布时展示，仅背景色克制表达） */}
        {session?.publish && (
          <Tooltip
            content={`已发布 v${session.publish.version} · ${session.publish.published_at}`}
            variant="multiline"
          >
            <span
              className="rounded bg-[var(--color-accent-subtle)] px-2 py-0.5 text-11 font-semibold text-[var(--color-accent)]"
            >
              已发布 v{session.publish.version}
            </span>
          </Tooltip>
        )}
        {/* 运行历史抽屉入口 */}
        <Tooltip content="运行历史与回放">
          <button
            onClick={onOpenHistory}
            disabled={!session}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
          >
            <History size={13} />
            历史
          </button>
        </Tooltip>
        {/* 图级环境变量入口（{{#env.x#}} 命名空间，对齐 Dify） */}
        <Tooltip content="图级环境变量（{{#env.名称#}} 引用）">
          <button
            onClick={onOpenEnv}
            disabled={!session}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
          >
            <Variable size={13} />
            环境
          </button>
        </Tooltip>
        {/* 导出 DSL：YAML 文件下载（定义态，可跨实例导入） */}
        <Tooltip content="导出 DSL 文件（YAML）">
          <button
            onClick={onExport}
            disabled={!session}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
          >
            <Download size={13} />
            导出
          </button>
        </Tooltip>
        {/* run 摘要：墙钟时长 + token 用量 */}
        {runState && (
          <Tooltip content={`运行 ${runState.run_id.slice(0, 8)}`}>
            <div
              className="flex items-center gap-1.5 rounded-full bg-[var(--color-bg-hover)] px-2 py-0.5 text-11 font-semibold text-[var(--color-text-tertiary)]"
            >
              {runDur !== null && <span>{fmtDuration(runDur)}</span>}
              <span>{runState.usage.total_tokens} tokens</span>
            </div>
          </Tooltip>
        )}
        {/* 进度条 */}
        {progress && progress.phase !== "end" && isRunning && (
          <div className="flex items-center gap-2">
            <div className="h-1.5 w-32 overflow-hidden rounded-full bg-[var(--color-bg-hover)]">
              <div
                className="h-full rounded-full bg-[var(--color-accent)] transition-all"
                style={{ width: `${progressPct}%` }}
              />
            </div>
            <span className="text-11 font-semibold text-[var(--color-text-tertiary)]">
              {progress.completedNodes + progress.failedNodes}/{progress.totalNodes}
            </span>
          </div>
        )}
        {progress?.phase === "end" && (
          <span
            className={`rounded-full px-2 py-0.5 text-11 font-semibold ${
              progress.status === "completed"
                ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                : "bg-[var(--color-error-subtle)] text-[var(--color-error)]"
            }`}
          >
            {progress.status === "completed" ? "执行完成" : "执行失败"}
          </span>
        )}

        <Tooltip content="保存编排">
          <button
            onClick={onSave}
            disabled={isRunning || !session}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
          >
            <Save size={13} />
            保存
          </button>
        </Tooltip>

        {/* 发布：保存草稿并发布为不可变版本（invoke 一律运行发布快照） */}
        <Tooltip content={session?.publish ? "发布新版本（覆盖当前发布版本）" : "发布当前草稿"}>
          <button
            onClick={onPublish}
            disabled={isRunning || !session || publishing}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
          >
            {publishing ? <Loader2 size={13} className="animate-spin" /> : <Rocket size={13} />}
            发布
          </button>
        </Tooltip>

        {/* 调用：blocking 运行发布快照（未发布时禁用） */}
        {session?.publish && (
          <Tooltip content="调用已发布版本（blocking 等待终态）">
            <button
              onClick={onInvoke}
              disabled={isRunning || invoking}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-1.5 text-12 font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-40"
            >
              {invoking ? <Loader2 size={13} className="animate-spin" /> : <Zap size={13} />}
              调用
            </button>
          </Tooltip>
        )}

        {/* 撤销/重做 */}
        <div className="flex items-center overflow-hidden rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)]">
          <Tooltip content="撤销 (Ctrl+Z)">
            <button
              onClick={onUndo}
              disabled={!canUndo || isRunning}
              aria-label="撤销"
              className="flex h-7 w-7 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
            >
              <Undo2 size={13} />
            </button>
          </Tooltip>
          <div className="h-4 w-px bg-[var(--color-border-subtle)]" />
          <Tooltip content="重做 (Ctrl+Shift+Z)">
            <button
              onClick={onRedo}
              disabled={!canRedo || isRunning}
              aria-label="重做"
              className="flex h-7 w-7 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
            >
              <Redo2 size={13} />
            </button>
          </Tooltip>
        </div>

        {isRunning ? (
          <button
            onClick={onStop}
            className="flex items-center gap-1.5 rounded-md bg-[var(--color-error)] px-3.5 py-1.5 text-12 font-semibold text-white transition-colors hover:bg-[var(--color-error-hover)]"
          >
            <Square size={12} fill="currentColor" />
            停止
          </button>
        ) : (
          <button
            onClick={onRun}
            className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3.5 py-1.5 text-12 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
          >
            <Play size={12} fill="currentColor" />
            执行
          </button>
        )}
      </div>
    </header>
  );
}
