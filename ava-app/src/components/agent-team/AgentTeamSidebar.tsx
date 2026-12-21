import { useMemo } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { Markdown } from "../common/Markdown";
import { Tooltip } from "../common/Tooltip";
import { useAgentTeamUiStore } from "../../store/agentTeamStore";
import type {
  AgentTeam,
  ConsensusState,
  TeamDeliverableFile,
  TeamTaskBoardItem,
} from "../../types/agentTeam";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import {
  getTaskBoardPhaseMeta,
  getTaskBoardStats,
  groupTaskBoardByPhase,
  reviewStatusLabel,
  KANBAN_COLUMN_PHASES,
  type KanbanPhase,
} from "./taskBoardUtils";

/** 文件名（路径末段）。 */
function fileName(path: string): string {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
}

/** 扩展名徽标（截断 4 字符，如 HTML / MD）。 */
function extLabel(path: string): string {
  const name = fileName(path);
  return name.includes(".") ? name.split(".").pop()!.toUpperCase().slice(0, 4) : "FILE";
}

interface AgentTeamSidebarProps {
  team: AgentTeam;
  agentNames: Record<string, string>;
  activeAgentId: string | null;
  /** 运行中活跃成员名单（null = 全员参与/非运行中），驱动「未参与」徽标 */
  activeMemberIds: string[] | null;
  /** 团队执行计划（tasks.json plan，由成员经 TeamTaskPlanWrite 确定） */
  teamPlan: string | null;
  taskBoard: TeamTaskBoardItem[];
  consensus: ConsensusState | null;
  focusedAgentId: string | null;
  onFocusAgent: (id: string | null) => void;
  /** 团队交付文件（成员 Present 宣告汇总，点击在 Canvas 打开预览） */
  deliverables: TeamDeliverableFile[];
}

interface SidebarSectionProps {
  sectionId: string;
  teamId: string;
  title: string;
  meta?: React.ReactNode;
  defaultExpanded?: boolean;
  children: React.ReactNode;
}

function SidebarSection({
  sectionId,
  teamId,
  title,
  meta,
  defaultExpanded = true,
  children,
}: SidebarSectionProps) {
  const isCollapsed = useAgentTeamUiStore((s) => s.isSectionCollapsed(teamId, sectionId));
  const toggleSection = useAgentTeamUiStore((s) => s.toggleSection);
  const expanded = defaultExpanded ? !isCollapsed : isCollapsed;
  const contentId = `section-${teamId}-${sectionId}`;
  const headerId = `${contentId}-header`;

  return (
    <section>
      <button
        type="button"
        onClick={() => toggleSection(teamId, sectionId)}
        aria-expanded={expanded}
        aria-controls={contentId}
        id={headerId}
        className="w-full flex items-center justify-between gap-3 pb-2 text-left border-b border-[var(--color-border-subtle)]"
      >
        <span className="text-11 font-semibold text-[var(--color-text-primary)]">{title}</span>
        <span className="flex items-center gap-2 text-11 font-medium text-[var(--color-text-tertiary)]">
          {meta ? <span>{meta}</span> : null}
          {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        </span>
      </button>
      {expanded && (
        <div id={contentId} role="region" aria-labelledby={headerId} className="pt-2.5 space-y-2.5">
          {children}
        </div>
      )}
    </section>
  );
}

interface KanbanColumnProps {
  phase: KanbanPhase;
  items: TeamTaskBoardItem[];
  selectedTaskId: string | null;
  onSelectTask: (id: string) => void;
}

function KanbanColumn({ phase, items, selectedTaskId, onSelectTask }: KanbanColumnProps) {
  const meta = getTaskBoardPhaseMeta(phase);
  if (items.length === 0) {
    return (
      <div className="flex flex-col gap-1.5 min-w-[140px]">
        <div className={`flex items-center justify-between px-2 py-1 rounded-md border text-11 font-semibold tracking-wide ${meta.colorClass}`}>
          <span>{meta.label}</span>
          <span className="opacity-60">0</span>
        </div>
        <div className="rounded-lg border border-dashed border-[var(--color-border-default)] py-3 text-center text-11 text-[var(--color-text-tertiary)] opacity-50">
          空
        </div>
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-1.5 min-w-[140px]">
      <div className={`flex items-center justify-between px-2 py-1 rounded-md border text-11 font-semibold tracking-wide ${meta.colorClass}`}>
        <span>{meta.label}</span>
        <span className="opacity-60">{items.length}</span>
      </div>
      <div className="flex flex-col gap-1.5 max-h-[280px] overflow-y-auto custom-scrollbar pr-0.5">
        {items.map((item) => {
          const isSelected = selectedTaskId === item.id;
          const review = reviewStatusLabel(item.review_status);
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectTask(item.id)}
              aria-pressed={isSelected}
              className={`relative text-left rounded-lg border px-2 py-2 text-11 transition-colors overflow-hidden ${
                isSelected
                  ? "border-[var(--color-accent)]/40 bg-[var(--color-accent)]/10"
                  : "border-[var(--color-border-default)] bg-[var(--color-bg-panel)] hover:bg-[var(--color-bg-hover)]"
              }`}
            >
              <div className={`absolute left-0 top-0 bottom-0 w-0.5 ${meta.barClass}`} />
              <div className="pl-1.5">
                <div className="font-semibold text-[var(--color-text-primary)] line-clamp-2">
                  {item.title}
                </div>
                <div className="mt-1 flex items-center gap-1.5 text-[var(--color-text-tertiary)]">
                  <span className="truncate">{item.assignee || "待分派"}</span>
                  {item.reviewer && (
                    <span className="opacity-60 shrink-0">审核: {item.reviewer}</span>
                  )}
                </div>
                {review && (
                  <div
                    className={`mt-1 inline-block px-1.5 py-0.5 rounded font-semibold ${
                      item.review_status === "approved"
                        ? "text-[var(--color-success)] bg-[var(--color-success)]/10"
                        : "text-[var(--color-warning)] bg-[var(--color-warning)]/10"
                    }`}
                  >
                    {review}
                  </div>
                )}
              </div>
            </button>
          );
        })}
      </div>
    </div>
  );
}

export function AgentTeamSidebar({
  team,
  agentNames,
  activeAgentId,
  activeMemberIds,
  teamPlan,
  taskBoard,
  consensus,
  focusedAgentId,
  onFocusAgent,
  deliverables,
}: AgentTeamSidebarProps) {
  const taskBoardPhaseFilter = useAgentTeamUiStore((s) => s.taskBoardPhaseFilter);
  const setTaskBoardPhaseFilter = useAgentTeamUiStore((s) => s.setTaskBoardPhaseFilter);
  const selectedTaskId = useAgentTeamUiStore((s) => s.selectedTaskId);
  const setSelectedTaskId = useAgentTeamUiStore((s) => s.setSelectedTaskId);

  const leaderName = useMemo(
    () =>
      team.leader_agent_id
        ? agentNames[team.leader_agent_id] || team.leader_agent_id
        : "自动选择",
    [agentNames, team.leader_agent_id],
  );

  const taskStats = useMemo(() => getTaskBoardStats(taskBoard), [taskBoard]);
  const groupedTasks = useMemo(() => groupTaskBoardByPhase(taskBoard), [taskBoard]);

  const consensusLabel = useMemo(() => {
    if (!consensus) return "未开始";
    switch (consensus.draft_status) {
      case "no_draft":
        return "未起草";
      case "awaiting_review":
        return "审核中";
      case "approved":
        return "已通过";
      case "concluded":
        return "已达成";
      case "failed":
        return "已失败";
      default:
        return "未开始";
    }
  }, [consensus]);

  const consensusTone = consensus?.conclusion_status === "reached"
    ? "text-[var(--color-success)]"
    : consensus?.conclusion_status === "failed"
      ? "text-[var(--color-error)]"
      : "text-[var(--color-accent)]";

  return (
    <div className="flex-[1.1] min-h-0 overflow-hidden bg-transparent theme-transition">
      <div className="h-full overflow-y-auto custom-scrollbar px-5 pt-5 pb-4 space-y-4">
        {/* 运行上下文 */}
        <SidebarSection
          sectionId="runtime-context"
          teamId={team.id}
          title="运行上下文"
        >
          <div className="grid grid-cols-2 gap-x-4 gap-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-11 font-medium text-[var(--color-text-tertiary)]">负责人</span>
              <span className="text-sm font-semibold tracking-tight text-[var(--color-text-primary)] truncate">
                {team.coordination_mode === "leader_driven" ? leaderName : "暂无"}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-11 font-medium text-[var(--color-text-tertiary)]">协调模式</span>
              <span className="text-sm font-semibold tracking-tight text-[var(--color-text-primary)] truncate">
                {team.coordination_mode === "leader_driven" ? "负责人调度" : "扁平协作"}
              </span>
            </div>
          </div>
        </SidebarSection>

        <SidebarSection
          sectionId="team-members"
          teamId={team.id}
          title="团队成员"
          meta={`${team.agent_configs?.length ?? 0} 人`}
        >
          <div className="flex flex-col gap-1.5">
            {(team.agent_configs ?? []).map((config) => {
              const id = config.agent_id;
              const isActive = activeAgentId === id;
              const isFocused = focusedAgentId === id;
              // 运行中且名单为子集 → 未入选成员标记「未参与」（扩员后随广播消失）。
              const isAbsent =
                team.status === "running" &&
                activeMemberIds !== null &&
                !activeMemberIds.includes(id);
              return (
                <div
                  key={id}
                  className={`flex items-center gap-2.5 px-1.5 py-1.5 rounded-lg transition-colors cursor-pointer ${
                    isFocused
                      ? "bg-[var(--color-accent)]/15"
                      : isActive
                        ? "bg-[var(--color-accent)]/10"
                        : "hover:bg-[var(--color-bg-hover)]"
                  }`}
                  onClick={() => onFocusAgent(id)}
                  role="button"
                  tabIndex={0}
                  aria-pressed={isFocused}
                  aria-label={`聚焦成员 ${agentNames[id] || config.agent_name} 的消息`}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onFocusAgent(id);
                    }
                  }}
                >
                  <div className={`w-8 h-8 rounded-lg flex items-center justify-center text-xs font-semibold transition-colors relative shrink-0 ${
                    isActive || isFocused
                      ? "bg-[var(--color-accent)] text-[var(--color-text-on-accent)]"
                      : "bg-[var(--color-bg-active)] text-[var(--color-text-tertiary)]"
                  }`}>
                    {config.agent_name.charAt(0).toUpperCase()}
                    {isActive && (
                      <div className="absolute -right-1 -top-1 w-2.5 h-2.5 bg-[var(--color-accent)] rounded-full border-2 border-[var(--color-bg-panel)] animate-pulse" />
                    )}
                  </div>
                  <div className="flex flex-col min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span className={`text-xs font-semibold truncate ${
                        isActive || isFocused ? "text-[var(--color-accent)]" : "text-[var(--color-text-primary)]"
                      }`}>
                        {config.agent_name}
                      </span>
                      {isActive && (
                        <span className="flex items-center gap-0.5 text-11 font-medium text-[var(--color-accent)]/80 shrink-0">
                          <span className="w-1 h-1 rounded-full bg-[var(--color-accent)] animate-pulse" />
                          发言中
                        </span>
                      )}
                      {isAbsent && (
                        <span className="text-11 font-medium text-[var(--color-text-tertiary)] bg-[var(--color-bg-active)] px-1.5 py-0.5 rounded-md shrink-0 border border-[var(--color-border-subtle)]">
                          未参与
                        </span>
                      )}
                    </div>
                    <span className={`text-11 font-medium ${
                      isActive || isFocused ? "text-[var(--color-accent)]/70" : "text-[var(--color-text-tertiary)]"
                    }`}>
                      {config.agent_type}
                      {config.model ? ` · ${config.model}` : ""}
                    </span>
                  </div>
                  {isFocused && (
                    <span className="text-11 font-semibold text-[var(--color-accent)] bg-[var(--color-accent)]/10 px-1.5 py-0.5 rounded-md shrink-0">
                      已聚焦
                    </span>
                  )}
                </div>
              );
            })}
            {focusedAgentId && (
              <button
                type="button"
                onClick={() => onFocusAgent(null)}
                className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)] underline underline-offset-2 self-start"
              >
                清除聚焦筛选
              </button>
            )}
          </div>
        </SidebarSection>

        {/* 任务板：团队成员经 TeamTask* 工具确定的任务（tasks.json 事实来源） */}
        <SidebarSection
          sectionId="task-board"
          teamId={team.id}
          title="任务板"
          meta={
            taskStats.total > 0 ? (
              <Tooltip
                content={`已完成 ${taskStats.completed} / 共 ${taskStats.total} 项`}
                side="top"
                wrapperClassName="inline-flex"
              >
                <span
                  className={`rounded-full border px-2 py-px text-11 font-semibold tracking-wide ${
                    taskStats.completionRate === 100
                      ? "border-[var(--color-success-muted)] bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                      : "border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  }`}
                >
                  完成: {taskStats.completed} / {taskStats.total}
                </span>
              </Tooltip>
            ) : null
          }
        >
          {taskBoard.length > 0 ? (
            <>
              {teamPlan && (
                <div className="rounded-lg border border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)] px-2.5 py-2 max-h-64 overflow-y-auto custom-scrollbar">
                  <Markdown content={teamPlan} className="text-11 leading-5 text-[var(--color-text-secondary)]" />
                </div>
              )}
              <div className="flex items-center gap-1 flex-wrap">
                <PhaseFilterChip
                  label="全部"
                  active={taskBoardPhaseFilter === "all"}
                  count={taskStats.total}
                  onClick={() => setTaskBoardPhaseFilter("all")}
                />
                {KANBAN_COLUMN_PHASES.map((phase) => (
                  <PhaseFilterChip
                    key={phase}
                    label={getTaskBoardPhaseMeta(phase).label}
                    active={taskBoardPhaseFilter === phase}
                    count={taskStats.byPhase[phase]}
                    onClick={() => setTaskBoardPhaseFilter(phase)}
                  />
                ))}
              </div>
              <div className="flex gap-2 overflow-x-auto custom-scrollbar pb-1 -mx-1 px-1">
                {(taskBoardPhaseFilter === "all"
                  ? KANBAN_COLUMN_PHASES
                  : [taskBoardPhaseFilter as KanbanPhase]
                ).map((phase) => (
                  <KanbanColumn
                    key={phase}
                    phase={phase}
                    items={groupedTasks[phase]}
                    selectedTaskId={selectedTaskId}
                    onSelectTask={setSelectedTaskId}
                  />
                ))}
              </div>
            </>
          ) : (
            <div className="text-11 leading-5 text-[var(--color-text-tertiary)]">
              团队成员创建任务后（TeamTaskCreate），这里会持续展示分派、执行与审核状态。
            </div>
          )}
        </SidebarSection>

        {/* 共识面板 */}
        <SidebarSection
          sectionId="consensus"
          teamId={team.id}
          title="共识面板"
          meta={consensusLabel}
        >
          {!consensus ? (
            <div className="text-11 leading-5 text-[var(--color-text-tertiary)]">
              团队尚未产生共识草案。
            </div>
          ) : (
            <div className="space-y-2.5">
              <div className="flex items-center justify-between gap-3 text-11 font-semibold">
                <span className="text-[var(--color-text-tertiary)] shrink-0">结论状态</span>
                <span className={`truncate ${consensusTone}`}>
                  {consensus.conclusion_status === "reached"
                    ? "已达成共识"
                    : consensus.conclusion_status === "failed"
                      ? "共识失败"
                      : "进行中"}
                </span>
              </div>
              {consensus.author_id && (
                <div className="flex items-center justify-between gap-3 text-11 font-semibold">
                  <span className="text-[var(--color-text-tertiary)] shrink-0">起草者</span>
                  <span className="text-[var(--color-text-primary)] truncate">
                    {agentNames[consensus.author_id] || consensus.author_id}
                  </span>
                </div>
              )}
              {consensus.reviews.length > 0 && (
                <div>
                  <div className="text-11 font-semibold text-[var(--color-text-tertiary)] mb-1">
                    审核记录
                  </div>
                  <div className="flex flex-col gap-1">
                    {consensus.reviews.map((r, i) => (
                      <div key={i} className="flex items-center justify-between gap-2 text-11">
                        <span className="text-[var(--color-text-primary)] truncate">
                          {agentNames[r.reviewer_id] || r.reviewer_id}
                        </span>
                        <span className={`shrink-0 font-semibold ${
                          r.verdict === "approved"
                            ? "text-[var(--color-success)]"
                            : r.verdict === "rework"
                              ? "text-[var(--color-warning)]"
                              : "text-[var(--color-text-tertiary)]"
                        }`}>
                          {r.verdict === "approved" ? "通过" : r.verdict === "rework" ? "返工" : r.verdict}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}
        </SidebarSection>

        {/* 团队产物：成员 Present 宣告汇总，点击在 Canvas 打开文件预览（对齐管家工作台产物列表） */}
        <SidebarSection
          sectionId="team-deliverables"
          teamId={team.id}
          title="团队产物"
          meta={`${deliverables.length} 项`}
        >
          {deliverables.length === 0 ? (
            <div className="text-11 leading-5 text-[var(--color-text-tertiary)]">
              成员用 Present 宣告的交付物会汇总在这里，点击可在画布中打开。
            </div>
          ) : (
            <div className="flex flex-col gap-1">
              {deliverables.map((file) => (
                <Tooltip
                  key={file.path}
                  content={file.description ? `${file.path}\n${file.description}` : file.path}
                  variant="multiline"
                  wrapperClassName="block w-full"
                >
                  <button
                    type="button"
                    onClick={() =>
                      useSessionArtifactStore.getState().openFilePath(file.path, team.workspace_path)
                    }
                    className="flex w-full items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
                  >
                    <span className="flex size-5 shrink-0 items-center justify-center rounded bg-[var(--color-bg-hover)] text-8 font-bold text-[var(--color-text-secondary)]">
                      {extLabel(file.path)}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-11 text-[var(--color-text-primary)]">
                      {file.display || fileName(file.path)}
                    </span>
                  </button>
                </Tooltip>
              ))}
            </div>
          )}
        </SidebarSection>

      </div>
    </div>
  );
}

interface PhaseFilterChipProps {
  label: string;
  active: boolean;
  count: number;
  onClick: () => void;
}

function PhaseFilterChip({ label, active, count, onClick }: PhaseFilterChipProps) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-pressed={active}
      className={`flex items-center gap-1 px-2 py-0.5 rounded-md text-11 font-semibold tracking-wide transition-colors border ${
        active
          ? "bg-[var(--color-accent)]/15 text-[var(--color-accent)] border-[var(--color-accent)]/30"
          : "bg-[var(--color-bg-panel)] text-[var(--color-text-tertiary)] border-[var(--color-border-default)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
      }`}
    >
      <span>{label}</span>
      <span className={`px-1 rounded ${active ? "bg-[var(--color-accent)]/20" : "bg-[var(--color-bg-active)]"} opacity-80`}>{count}</span>
    </button>
  );
}
