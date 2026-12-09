// 智能体节点列表：`标签 · 工具名 · Nk tok · N 工具` 实时刷新（对齐 AgentList 范式）。

import { CheckCircle, CircleDashed, Loader, MinusCircle, Wrench } from "lucide-react";
import type { WorkflowAgentView } from "../../types/workflow";
import { humanizeTool } from "../../constants/toolNames";

/** token 数人类可读（1234 → "1.2k"）。 */
function formatTokens(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

/** agent 视图展示名：label 优先，缺省「子智能体 N」。 */
export function agentDisplayName(agent: WorkflowAgentView): string {
  return agent.label?.trim() || `子智能体 ${agent.seq + 1}`;
}

/** 最近工具名 → 中文短语（未登记名回退原名）。 */
function friendlyTool(name: string): string {
  const { pre, obj, post } = humanizeTool(name);
  const text = `${pre}${obj}${post}`.trim();
  return text || name;
}

interface AgentNodeListProps {
  agents: WorkflowAgentView[];
  /** 阶段过滤（null/"all" 显示全部）。 */
  phaseFilter?: string | null;
}

/** 工作流子智能体节点列表（行式布局，状态用颜色与图标表达，不做卡片堆叠）。 */
export function AgentNodeList({ agents, phaseFilter }: AgentNodeListProps) {
  const visible =
    !phaseFilter || phaseFilter === "all"
      ? agents
      : agents.filter((agent) => agent.phase === phaseFilter);

  if (visible.length === 0) {
    return (
      <div className="px-1 py-2 text-12 text-[var(--color-text-quaternary)]">
        暂无智能体调用
      </div>
    );
  }

  return (
    <div className="flex flex-col">
      {visible.map((agent) => (
        <AgentRow key={agent.seq} agent={agent} />
      ))}
    </div>
  );
}

function AgentRow({ agent }: { agent: WorkflowAgentView }) {
  const running = agent.status === "running";
  return (
    <div className="flex items-baseline gap-2 rounded-sm px-1 py-1 text-12 leading-[1.6] transition-colors hover:bg-[var(--color-bg-hover)]">
      <span className="flex w-3.5 shrink-0 self-center">
        {running ? (
          <Loader size={12} className="animate-spin text-[var(--color-accent)]" />
        ) : agent.status === "ok" ? (
          <CheckCircle size={12} className="text-[var(--color-text-quaternary)]" />
        ) : agent.status === "skipped" ? (
          <MinusCircle size={12} className="text-[var(--color-text-quaternary)]" />
        ) : (
          <CircleDashed size={12} className="text-[var(--color-text-quaternary)]" />
        )}
      </span>
      <span
        className={`min-w-0 shrink-0 font-medium ${
          running ? "text-[var(--color-text-primary)]" : "text-[var(--color-text-secondary)]"
        }`}
      >
        {agentDisplayName(agent)}
      </span>
      {agent.last_tool && (
        <span className="flex min-w-0 flex-1 items-baseline gap-1 text-[var(--color-text-tertiary)]">
          <Wrench size={10} className="shrink-0 self-center" />
          <span className="truncate">{friendlyTool(agent.last_tool)}</span>
        </span>
      )}
      <span className="ml-auto flex shrink-0 items-baseline gap-1.5 tabular-nums text-[var(--color-text-quaternary)]">
        {agent.token_count > 0 && <span>{formatTokens(agent.token_count)} tok</span>}
        {agent.tool_count > 0 && <span>· {agent.tool_count} 工具</span>}
        {!running && (
          <span>
            ·{" "}
            {agent.status === "ok"
              ? "已完成"
              : agent.status === "skipped"
                ? "已跳过"
                : "失败"}
          </span>
        )}
      </span>
    </div>
  );
}
