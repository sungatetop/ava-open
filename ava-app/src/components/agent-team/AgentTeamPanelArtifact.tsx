// 团队面板 Canvas 标签页：运行上下文 / 团队成员 / 任务板 / 共识面板 + 系统运行状态。
// 由团队详情页在进入时创建、离开时关闭（仅团队页可用）；数据直接取自 teamDetailStore，
// 避免与详情页做 props 透传。
import { useMemo } from "react";
import { useTeamDetailStore } from "../../store/teamStore";
import { useAgentTeamUiStore } from "../../store/agentTeamStore";
import type { TeamDeliverableFile } from "../../types/agentTeam";
import type { Message } from "../../types/chat";
import { AgentTeamSidebar } from "./AgentTeamSidebar";
import { AgentTeamConsole } from "./AgentTeamConsole";

/** 团队面板 Canvas 标签 id（全局唯一，随团队详情页开合）。 */
export const AGENT_TEAM_PANEL_ARTIFACT_ID = "agent-team-panel";

/** 从团队消息流收集交付文件：notice kind=team_deliverables 的载荷由
 *  `{ files: [{ path, display, description }] }` 组成，按路径去重（后宣告覆盖），最新在前。 */
function collectDeliverables(messages: Message[]): TeamDeliverableFile[] {
  const seen = new Map<string, TeamDeliverableFile>();
  for (const message of messages) {
    if (message.notice?.kind !== "team_deliverables") continue;
    let files: unknown;
    try {
      files = (JSON.parse(message.content) as { files?: unknown }).files;
    } catch {
      continue;
    }
    if (!Array.isArray(files)) continue;
    for (const file of files as TeamDeliverableFile[]) {
      if (file?.path) seen.set(file.path, file);
    }
  }
  return [...seen.values()].reverse();
}

export function AgentTeamPanelArtifact() {
  const team = useTeamDetailStore((s) => s.team);
  const messages = useTeamDetailStore((s) => s.messages);
  const logs = useTeamDetailStore((s) => s.logs);
  const activeAgentId = useTeamDetailStore((s) => s.activeAgentId);
  const activeMemberIds = useTeamDetailStore((s) => s.activeMemberIds);
  const currentTurn = useTeamDetailStore((s) => s.currentTurn);
  const teamPlan = useTeamDetailStore((s) => s.teamPlan);
  const taskBoard = useTeamDetailStore((s) => s.taskBoard);
  const consensus = useTeamDetailStore((s) => s.consensus);

  const focusedAgentId = useAgentTeamUiStore((s) => s.focusedAgentId);
  const setFocusedAgentId = useAgentTeamUiStore((s) => s.setFocusedAgentId);

  const agentNames = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of team?.agent_configs ?? []) map[c.agent_id] = c.agent_name;
    return map;
  }, [team]);

  const deliverables = useMemo(() => collectDeliverables(messages), [messages]);

  if (!team) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--color-text-tertiary)]">
        团队不存在
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden bg-[var(--color-bg-panel)] theme-transition">
      <AgentTeamSidebar
        team={team}
        agentNames={agentNames}
        activeAgentId={activeAgentId}
        activeMemberIds={activeMemberIds}
        teamPlan={teamPlan}
        taskBoard={taskBoard}
        consensus={consensus}
        focusedAgentId={focusedAgentId}
        onFocusAgent={setFocusedAgentId}
        deliverables={deliverables}
      />
      <AgentTeamConsole
        team={team}
        currentTurn={currentTurn}
        logs={logs}
        activeAgentId={activeAgentId}
        agentNames={agentNames}
      />
    </div>
  );
}
