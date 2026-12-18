import React from "react";
import { ChevronDown, ChevronRight, Plus, MoreHorizontal } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import { SessionItem } from "./SessionItem";
import { TaskGroupItem } from "./TaskGroupItem";
import {
  PAGE_SIZE,
  WS_ROW_ACTION,
  type WorkspaceEntry,
  type WorkspaceGroup,
} from "./sidebarShared";

/** 侧边栏「工作空间」区：分组标题 + 会话列表（懒加载 / 任务组折叠 / roving tabindex）。 */
export function WorkspaceSection({
  workspaceGroupList,
  workspaceEntries,
  searching,
  workspaceName,
  expandedWorkspaceIds,
  expandedTaskGroups,
  visibleCounts,
  currentSessionId,
  runningSessions,
  focusedSessionId,
  editingSessionId,
  editTitle,
  onToggleWorkspaceGroup,
  onToggleTaskGroup,
  onLoadMore,
  onCreateTask,
  onOpenWsMenu,
  onEditTitleChange,
  onStartEdit,
  onSaveEdit,
  onCancelEdit,
  onDelete,
  onOpen,
  onTabStopChange,
}: {
  workspaceGroupList: WorkspaceGroup[];
  workspaceEntries: Map<string, WorkspaceEntry[]>;
  /** 是否处于会话搜索态：搜索时忽略分页上限并强制展开分组（B-1）。 */
  searching?: boolean;
  workspaceName: (workspaceId: string, fallbackPath?: string) => string;
  expandedWorkspaceIds: Record<string, boolean>;
  expandedTaskGroups: Record<string, boolean>;
  visibleCounts: Record<string, number>;
  currentSessionId: string | null;
  runningSessions: string[];
  focusedSessionId: string | null;
  editingSessionId: string | null;
  editTitle: string;
  onToggleWorkspaceGroup: (workspaceId: string) => void;
  onToggleTaskGroup: (key: string) => void;
  onLoadMore: (workspaceId: string) => void;
  onCreateTask: (workspaceId: string) => void;
  onOpenWsMenu: (x: number, y: number, workspaceId: string, path: string) => void;
  onEditTitleChange: (v: string) => void;
  onStartEdit: (e: React.MouseEvent, id: string, title: string) => void;
  onSaveEdit: (e: React.MouseEvent, id: string) => void;
  onCancelEdit: (e: React.MouseEvent) => void;
  onDelete: (e: React.MouseEvent, id: string) => void;
  onOpen: (id: string) => void;
  onTabStopChange: (id: string) => void;
}) {
  return (
    <div className="px-0.5 space-y-1.5">
      <div className="flex items-center justify-between px-2.5 pt-0.5">
        <span className="text-11 font-semibold text-[var(--color-text-tertiary)] tracking-wider">工作空间</span>
      </div>

      {/* 工作空间分组之间 8px 分隔：补回「常驻日期消失」后的纵向信息节奏（评审 §6.3.7） */}
      <div className="space-y-2">
        {workspaceGroupList.length === 0 ? (
          <div className="px-2.5 py-2 text-12 text-[var(--color-text-tertiary)]">
            {searching ? "没有匹配的会话" : "暂无会话"}
          </div>
        ) : (
          workspaceGroupList.map(({ id: workspaceId, path: registeredPath, sessions: groupSessions }) => {
            // 搜索时强制展开：命中项不应因用户先前折叠过分组而不可见。
            const expanded = searching ? true : expandedWorkspaceIds[workspaceId] !== false;
            const first = groupSessions[0];
            const label = workspaceName(workspaceId, registeredPath || first?.workspace_path);
            const wsPath = registeredPath || first?.workspace_path || "";
            return (
              <div key={workspaceId} className="space-y-0.5">
                <div className="group/ws flex w-full items-center gap-1.5 rounded-sm px-1.5 py-1 transition-colors hover:bg-[var(--color-bg-hover)]">
                  <Tooltip
                    content={expanded ? `收起「${label}」分组` : `展开「${label}」分组`}
                    variant="multiline"
                    side="bottom"
                    wrapperClassName="block min-w-0 flex-1"
                  >
                    <button
                      onClick={() => onToggleWorkspaceGroup(workspaceId)}
                      aria-label={expanded ? `收起分组 ${label}` : `展开分组 ${label}`}
                      aria-expanded={expanded}
                      className="flex w-full min-w-0 items-center gap-1.5 text-left"
                    >
                      {expanded ? (
                        <ChevronDown size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
                      ) : (
                        <ChevronRight size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
                      )}
                      <span className="min-w-0 flex-1 truncate text-13 font-medium text-[var(--color-text-primary)]">
                        {label}
                      </span>
                    </button>
                  </Tooltip>
                  <div className="hidden shrink-0 items-center gap-0.5 group-hover/ws:flex">
                    <Tooltip content="创建新任务" side="bottom">
                      <button
                        onClick={() => onCreateTask(workspaceId)}
                        className={WS_ROW_ACTION}
                        aria-label="创建新任务"
                      >
                        <Plus size={13} />
                      </button>
                    </Tooltip>
                    <Tooltip content="更多操作" side="bottom">
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          const rect = e.currentTarget.getBoundingClientRect();
                          onOpenWsMenu(rect.left, rect.bottom + 4, workspaceId, wsPath);
                        }}
                        className={WS_ROW_ACTION}
                        aria-label="更多操作"
                      >
                        <MoreHorizontal size={13} />
                      </button>
                    </Tooltip>
                  </div>
                </div>

                {expanded && (
                  <div className="ml-3 space-y-0.5" role="listbox" aria-label={`${label} 的会话`}>
                    {(() => {
                      const entries = workspaceEntries.get(workspaceId) ?? [];
                      // 搜索态不分页：命中项必须一次全量可见，否则用户会误判「没搜到」。
                      const visibleCount = searching ? entries.length : (visibleCounts[workspaceId] ?? PAGE_SIZE);
                      const shown = entries.slice(0, visibleCount);
                      // 已渲染的会话项（折叠的任务组内运行记录不参与 roving tabindex）。
                      const renderedIds: string[] = [];
                      for (const entry of shown) {
                        if (entry.kind === "session") renderedIds.push(entry.session.id);
                        else if (expandedTaskGroups[entry.group.key]) {
                          renderedIds.push(...entry.group.sessions.map((s) => s.id));
                        }
                      }
                      const tabStopId =
                        focusedSessionId && renderedIds.includes(focusedSessionId)
                          ? focusedSessionId
                          : currentSessionId && renderedIds.includes(currentSessionId)
                            ? currentSessionId
                            : renderedIds[0];
                      return (
                        <>
                          {entries.length === 0 && (
                            <div className="px-2 py-1.5 text-12 text-[var(--color-text-quaternary)]">
                              暂无会话
                            </div>
                          )}
                          {shown.map((entry) =>
                            entry.kind === "session" ? (
                              <SessionItem
                                key={entry.session.id}
                                session={entry.session}
                                active={currentSessionId === entry.session.id}
                                tabStop={entry.session.id === tabStopId}
                                running={runningSessions.includes(entry.session.id)}
                                editing={editingSessionId === entry.session.id}
                                editTitle={editTitle}
                                onEditTitleChange={onEditTitleChange}
                                onStartEdit={onStartEdit}
                                onSaveEdit={onSaveEdit}
                                onCancelEdit={onCancelEdit}
                                onDelete={onDelete}
                                onOpen={onOpen}
                                onTabStopChange={onTabStopChange}
                              />
                            ) : (
                              <TaskGroupItem
                                key={entry.group.key}
                                group={entry.group}
                                expanded={expandedTaskGroups[entry.group.key] === true}
                                containsActive={entry.group.sessions.some((s) => s.id === currentSessionId)}
                                anyRunning={entry.group.sessions.some((s) => runningSessions.includes(s.id))}
                                onToggle={() => onToggleTaskGroup(entry.group.key)}
                              >
                                {entry.group.sessions.map((run) => (
                                  <SessionItem
                                    key={run.id}
                                    session={run}
                                    active={currentSessionId === run.id}
                                    tabStop={run.id === tabStopId}
                                    running={runningSessions.includes(run.id)}
                                    editing={false}
                                    editTitle=""
                                    taskRun
                                    onEditTitleChange={onEditTitleChange}
                                    onStartEdit={onStartEdit}
                                    onSaveEdit={onSaveEdit}
                                    onCancelEdit={onCancelEdit}
                                    onDelete={onDelete}
                                    onOpen={onOpen}
                                    onTabStopChange={onTabStopChange}
                                  />
                                ))}
                              </TaskGroupItem>
                            )
                          )}
                          {!searching && entries.length > visibleCount && (
                            <button
                              onClick={() => onLoadMore(workspaceId)}
                              className="flex w-full items-center gap-1.5 rounded-sm px-2 py-1.5 text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
                            >
                              <ChevronDown size={12} className="shrink-0" />
                              加载更多（剩余 {entries.length - visibleCount} 条）
                            </button>
                          )}
                        </>
                      );
                    })()}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
