// 时间线内嵌工作流分支：折叠头（run 名 + 状态 + 进度）+ 展开后阶段/智能体树。
// 默认折叠（对齐设计 P4 验收）；订阅 /ws/workflow/{runId}，状态经 workflowStore 归约。

import { useEffect, useState } from "react";
import {
  ChevronRight,
  CircleCheck,
  CircleX,
  Loader,
  OctagonPause,
  RotateCcw,
  Workflow,
} from "lucide-react";
import { useWorkflowStore } from "../../store/workflowStore";
import { AgentNodeList } from "./AgentNodeList";
import { PhaseSidebar } from "./PhaseSidebar";

/** run 状态 → 中文文案。 */
function statusText(status: string): string {
  switch (status) {
    case "running":
      return "运行中";
    case "completed":
      return "已完成";
    case "failed":
      return "失败";
    case "killed":
      return "已终止";
    default:
      return status;
  }
}

/** 毫秒时间戳 / RFC3339 → 本地短时间（HH:mm）。 */
function shortTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
}

interface WorkflowBranchProps {
  runId: string;
  /** 消息侧携带的展示名（run 快照缺失时的兜底）。 */
  name?: string;
}

/** 时间线内嵌工作流分支（独立于 orchestration 组件与 store）。 */
export function WorkflowBranch({ runId, name }: WorkflowBranchProps) {
  const run = useWorkflowStore((state) => state.runs[runId]);
  const subscribe = useWorkflowStore((state) => state.subscribe);
  const unsubscribe = useWorkflowStore((state) => state.unsubscribe);
  const killRun = useWorkflowStore((state) => state.killRun);
  const resumeRun = useWorkflowStore((state) => state.resumeRun);

  const [open, setOpen] = useState(false);
  const [phaseFilter, setPhaseFilter] = useState("all");

  useEffect(() => {
    subscribe(runId);
    return () => unsubscribe(runId);
  }, [runId, subscribe, unsubscribe]);

  const running = run?.status === "running";
  const agents = run?.agents ?? [];
  const doneCount = agents.filter((agent) => agent.status !== "running").length;
  const progress =
    agents.length > 0
      ? running
        ? `已完成 ${doneCount}/${agents.length}`
        : `${doneCount}/${agents.length}`
      : undefined;

  const displayName = run?.name || name || "工作流";

  return (
    <div className="mt-1 overflow-hidden rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
      {/* 折叠头：图标 + run 名 + 状态 + 进度 */}
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center gap-2 px-3 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        {running ? (
          <Loader size={13} className="animate-spin text-[var(--color-accent)]" />
        ) : (
          <Workflow size={13} className="text-[var(--color-text-tertiary)]" />
        )}
        <span className="min-w-0 flex-1 truncate text-13 font-medium text-[var(--color-text-primary)]">
          {displayName}
        </span>
        <span
          className={`shrink-0 text-11 ${
            running
              ? "text-[var(--color-accent)]"
              : "text-[var(--color-text-tertiary)]"
          }`}
        >
          {statusText(run?.status ?? "running")}
        </span>
        {progress && (
          <span className="shrink-0 tabular-nums text-11 text-[var(--color-text-quaternary)]">
            {progress}
          </span>
        )}
        <span
          className={`flex shrink-0 text-[var(--color-text-quaternary)] transition-transform ${
            open ? "rotate-90" : ""
          }`}
        >
          <ChevronRight size={14} />
        </span>
      </button>

      {open && (
        <div className="border-t border-[var(--color-border-subtle)]">
          {run ? (
            <div className="flex gap-3 px-3 py-2">
              {/* 左：阶段侧栏 */}
              <PhaseSidebar
                declaredPhases={run.declared_phases}
                agents={agents}
                currentPhase={run.current_phase}
                phasesDone={run.phases_done}
                selected={phaseFilter}
                onSelect={setPhaseFilter}
              />
              {/* 右：智能体列表 + 结果/错误 */}
              <div className="min-w-0 flex-1">
                <AgentNodeList agents={agents} phaseFilter={phaseFilter} />
                {run.error && (
                  <div className="mt-1 flex items-baseline gap-1.5 px-1 text-12 leading-[1.6] text-[var(--color-text-secondary)]">
                    <CircleX size={12} className="shrink-0 self-center text-[var(--color-text-tertiary)]" />
                    <span className="min-w-0 break-words">{run.error}</span>
                  </div>
                )}
                {run.return_value !== undefined && run.return_value !== null && (
                  <div className="mt-1 px-1 text-12 leading-[1.6]">
                    <span className="text-[var(--color-text-tertiary)]">返回结果：</span>
                    <span className="break-words text-[var(--color-text-secondary)]">
                      {typeof run.return_value === "string"
                        ? run.return_value
                        : JSON.stringify(run.return_value)}
                    </span>
                  </div>
                )}
                {/* 终止 / 断点续跑（无框按钮，保持克制） */}
                <div className="mt-1.5 flex items-center gap-3 px-1">
                  {running && (
                    <button
                      type="button"
                      onClick={() => void killRun(runId)}
                      className="flex items-center gap-1 text-12 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
                    >
                      <OctagonPause size={12} />
                      终止执行
                    </button>
                  )}
                  {(run.status === "failed" || run.status === "killed") && (
                    <button
                      type="button"
                      onClick={() => void resumeRun(runId)}
                      className="flex items-center gap-1 text-12 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
                    >
                      <RotateCcw size={12} />
                      从断点续跑
                    </button>
                  )}
                  <span className="ml-auto shrink-0 text-11 tabular-nums text-[var(--color-text-quaternary)]">
                    开始于 {shortTime(run.started_at)}
                  </span>
                </div>
              </div>
            </div>
          ) : (
            <div className="flex items-center gap-2 px-3 py-3 text-12 text-[var(--color-text-tertiary)]">
              <CircleCheck size={12} className="shrink-0 opacity-0" />
              正在连接工作流…
            </div>
          )}
        </div>
      )}
    </div>
  );
}
