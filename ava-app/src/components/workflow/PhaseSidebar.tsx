// 阶段侧栏：`全部` 聚合 + 各阶段（预声明 ∪ 实际出现），运行中 spinner。
// 点击切换 AgentNodeList 的阶段过滤。

import { Loader } from "lucide-react";
import { CheckCircle } from "lucide-react";
import { Tooltip } from "../common/Tooltip";
import type { WorkflowAgentView, WorkflowPhaseDecl } from "../../types/workflow";

interface PhaseSidebarProps {
  /** 预声明阶段；run 快照可能缺失（如 agent 自建工作流未声明），按空数组处理。 */
  declaredPhases?: WorkflowPhaseDecl[];
  agents: WorkflowAgentView[];
  currentPhase?: string;
  phasesDone?: string[];
  selected: string;
  onSelect: (phase: string) => void;
}

/** 收集阶段清单：预声明在前，agent 实际出现的阶段（去重）补后。 */
export function collectPhases(
  declaredPhases: WorkflowPhaseDecl[] | undefined,
  agents: WorkflowAgentView[],
): string[] {
  const phases: string[] = [];
  for (const phase of Array.isArray(declaredPhases) ? declaredPhases : []) {
    if (phase.title && !phases.includes(phase.title)) phases.push(phase.title);
  }
  for (const agent of agents) {
    if (agent.phase && !phases.includes(agent.phase)) phases.push(agent.phase);
  }
  return phases;
}

/** 阶段侧栏（窄列；选中项用背景色高亮，无阴影/描边）。 */
export function PhaseSidebar({
  declaredPhases,
  agents,
  currentPhase,
  phasesDone,
  selected,
  onSelect,
}: PhaseSidebarProps) {
  const phases = collectPhases(declaredPhases, agents);

  const itemClass = (active: boolean) =>
    `flex w-full items-center gap-1.5 rounded-sm px-2 py-1 text-left text-12 transition-colors ${
      active
        ? "bg-[var(--color-bg-active)] font-medium text-[var(--color-text-primary)]"
        : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
    }`;

  return (
    <div className="flex w-28 shrink-0 flex-col gap-0.5">
      <button
        type="button"
        onClick={() => onSelect("all")}
        className={itemClass(selected === "all")}
      >
        <span className="min-w-0 flex-1 truncate">全部</span>
        <span className="shrink-0 tabular-nums text-11 text-[var(--color-text-quaternary)]">
          {agents.length}
        </span>
      </button>
      {phases.map((phase) => {
        const running = currentPhase === phase;
        const done = (phasesDone ?? []).includes(phase);
        const count = agents.filter((agent) => agent.phase === phase).length;
        const detail = declaredPhases?.find((p) => p.title === phase)?.detail;
        return (
          <Tooltip
            key={phase}
            content={detail ?? ""}
            variant="multiline"
            disabled={!detail}
            side="right"
            wrapperClassName="block w-full"
          >
            <button
              type="button"
              onClick={() => onSelect(phase)}
              className={itemClass(selected === phase)}
            >
              {running ? (
                <Loader size={11} className="shrink-0 animate-spin text-[var(--color-accent)]" />
              ) : done ? (
                <CheckCircle size={11} className="shrink-0 text-[var(--color-text-quaternary)]" />
              ) : (
                <span className="w-[11px] shrink-0" />
              )}
              <span className="min-w-0 flex-1 truncate">{phase}</span>
              {count > 0 && (
                <span className="shrink-0 tabular-nums text-11 text-[var(--color-text-quaternary)]">
                  {count}
                </span>
              )}
            </button>
          </Tooltip>
        );
      })}
    </div>
  );
}
