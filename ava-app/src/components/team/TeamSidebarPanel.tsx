import { useEffect, useState } from "react";
import { ChevronDown, ChevronLeft, ChevronRight, Loader2, Plus, Trash2, Unplug } from "lucide-react";
import { useAppViewStore } from "../../store/appViewStore";
import { useGroupStore } from "../../store/groupStore";
import { useTeamRuntimeStore } from "../../store/teamRuntimeStore";
import { useTeamList } from "../../hooks/useTeamList";
import { teamStatusLabel } from "../../utils/teamStatus";
import type { AgentTeam } from "../../types/agentTeam";
import { CreateAgentTeamModal } from "../agent-team/CreateAgentTeamModal";
import { CreateGroupModal } from "../group/CreateGroupModal";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";

/** Team 模式侧边栏。
 *
 * 结构：
 *  - 快捷操作：发起同事群聊、创建智能体团队
 *  - 同事群聊 · 跨实例通信：群列表（含未读数/待处理邀请），点击进入群聊视图
 *  - 智能体团队：团队列表，点击进入详情
 */
export function TeamSidebarPanel() {
  const currentView = useAppViewStore((s) => s.currentView);
  const selectedTeamId = useAppViewStore((s) => s.selectedTeamId);
  const openTeamSession = useAppViewStore((s) => s.openTeamSession);
  const closeTeamSession = useAppViewStore((s) => s.closeTeamSession);
  const selectedGroupId = useAppViewStore((s) => s.selectedGroupId);
  const openGroupSession = useAppViewStore((s) => s.openGroupSession);
  const groups = useGroupStore((s) => s.groups);
  const loadGroups = useGroupStore((s) => s.loadGroups);
  const groupLoadError = useGroupStore((s) => s.loadError);
  const [isCreateTeamOpen, setIsCreateTeamOpen] = useState(false);
  const [isCreateGroupOpen, setIsCreateGroupOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<AgentTeam | null>(null);
  const [deleting, setDeleting] = useState(false);
  /** 智能体团队区块折叠态（仅收起列表，标题行常驻）。 */
  const [isTeamsCollapsed, setIsTeamsCollapsed] = useState(false);
  /** 同事群聊区块折叠态（向上收起列表，标题行常驻）。 */
  const [isGroupsCollapsed, setIsGroupsCollapsed] = useState(false);
  const runtimeStatus = useTeamRuntimeStore((s) => s.runtimeStatus);
  const { teams, total, loading, loadingMore, hasMore, loadMore, prepend, remove } =
    useTeamList({ errorTitle: "加载团队失败" });

  useEffect(() => {
    void loadGroups();
    // UX 报告缺陷 D2：启动群列表兜底刷新（focus / 可见性恢复 / 定时轮询），
    // 覆盖 WS 断链或外部（REST/他实例）变更导致的侧栏陈旧。
    useGroupStore.getState().startFallbackRefresh();
  }, [loadGroups]);

  /** 是否正打开某个团队详情（决定区块标题是否充当「返回列表」按钮）。 */
  const hasOpenTeam = currentView === "agent_team" && !!selectedTeamId;

  const handleTeamCreated = (team: unknown) => {
    const t = team as AgentTeam;
    prepend(t);
    setIsCreateTeamOpen(false);
    if (t?.id) openTeamSession(t.id);
  };

  /** 群副标题：成员数 / 邀请状态。 */
  const groupSubtitle = (g: (typeof groups)[number]) => {
    if (g.my_status === "Invited") return "邀请待处理";
    return `${g.members.length} 位成员`;
  };

  const confirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    const ok = await remove(deleteTarget);
    setDeleting(false);
    if (!ok) return;
    setDeleteTarget(null);
    // 删除的是当前打开的团队 → 关闭右侧详情，切回团队列表（否则详情仍渲染已删团队）。
    if (deleteTarget.id === selectedTeamId) closeTeamSession();
  };

  return (
    /* 三段式纵向布局：快捷操作固定，同事群聊与智能体团队各自独立滚动。
       必须整体是 min-h-0 flex-1 的 flex 列，子孙才能在父高度内滚动
       （父级高度由 Sidebar 的 flex 分配决定，不设 flex-1 则高度随内容增长、
       overflow-y-auto 永不触发）。 */
    <nav className="mt-1 mb-3 flex min-h-0 flex-1 flex-col">
      {/* 快捷操作：固定，跟随面板不滚动（无区块标题，两个按钮自成一组） */}
      <div className="shrink-0">
        {/* 水平内缩下沉到包裹层：按钮 w-full 再叠 mx 会超出父宽 4px 并撑出横向滚动。 */}
        <div className="mx-0.5">
          <button
            onClick={() => setIsCreateGroupOpen(true)}
            className="flex w-full cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-13 font-semibold text-[var(--color-accent)]">
              <Plus size={16} />
            </div>
            <span className="truncate text-14 font-medium text-[var(--color-text-primary)]">
              发起同事群聊
            </span>
          </button>
          <button
            onClick={() => setIsCreateTeamOpen(true)}
            className="flex w-full cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-13 font-semibold text-[var(--color-accent)]">
              <Plus size={16} />
            </div>
            <span className="truncate text-14 font-medium text-[var(--color-text-primary)]">
              创建智能体团队
            </span>
          </button>
        </div>
      </div>

      {/* 同事群聊 · 跨实例通信：独立滚动区。标题行可点击向上折叠。
          默认高度按内容自适应，封顶面板的 40%（群列表过长时在自身内部滚动）；
          自身折叠时仅剩标题行；团队区折叠时解除 40% 上限并占满释放出的剩余空间。 */}
      <div
        className={`mt-2 flex min-h-0 flex-col ${
          isGroupsCollapsed ? "shrink-0" : isTeamsCollapsed ? "flex-1" : "max-h-[40%]"
        }`}
      >
        {/* 标题行为真折叠按钮（aria-expanded），chevron 朝上表示向上收起。 */}
        <div className="flex shrink-0 items-center px-2.5 py-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
          <button
            type="button"
            onClick={() => setIsGroupsCollapsed((v) => !v)}
            aria-expanded={!isGroupsCollapsed}
            className="-mx-0.5 flex min-w-0 flex-1 items-center rounded-sm py-0.5 text-left transition-colors hover:text-[var(--color-text-secondary)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
          >
            <ChevronRight
              size={12}
              className={`mr-0.5 shrink-0 transition-transform ${isGroupsCollapsed ? "" : "-rotate-90"}`}
            />
            <span className="shrink-0">同事群聊 · 跨实例通信</span>
            <span className="ml-1.5 inline-flex min-w-[16px] shrink-0 items-center justify-center rounded-full bg-[var(--color-bg-active)] px-1.5 py-0.5 text-center text-11 font-medium leading-none text-[var(--color-text-secondary)]">
              {groups.length}
            </span>
          </button>
        </div>
        {/* overflow-x-hidden：overflow-y 非 visible 时 overflow-x 会被计算为 auto，
            不加则窄侧栏下会冒出水平滚动条。 */}
        {!isGroupsCollapsed && (
        <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto custom-scrollbar">
          {groupLoadError ? (
            /* UX 报告缺陷⑪：广场服务未连接（后端 503 square not enabled）时
               展示「服务未就绪」引导态，替代弹错误卡片。
               UX 报告 V10：压缩到两行（标题行内联重试 + 一行短说明），
               避免四行占位挤压侧栏功能空间。 */
            <div className="px-3 py-2">
              <div className="flex items-center gap-1.5 text-12 font-medium text-[var(--color-text-secondary)]">
                <Unplug size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
                <span className="truncate">同事群聊服务未就绪</span>
                <button
                  type="button"
                  onClick={() => void loadGroups()}
                  className="ml-auto shrink-0 rounded-sm px-1.5 py-0.5 text-11 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                >
                  重试
                </button>
              </div>
              <p className="mt-0.5 truncate text-11 leading-relaxed text-[var(--color-text-tertiary)]">
                连接外部广场服务后可用
              </p>
            </div>
          ) : groups.length === 0 ? (
            <div className="px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
              暂无同事群聊
            </div>
          ) : (
            groups.map((g) => (
              <div
                key={g.id}
                onClick={() => openGroupSession(g.id)}
                className={`mx-0.5 flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 transition-colors ${
                  currentView === "group_chat" && selectedGroupId === g.id
                    ? "bg-[var(--color-accent-subtle)]"
                    : "hover:bg-[var(--color-bg-hover)]"
                }`}
              >
                <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-13 font-semibold text-[var(--color-accent)]">
                  {g.name.slice(0, 1)}
                </div>
                <div className="min-w-0 flex-1">
                  <Tooltip content={g.name} variant="multiline" wrapperClassName="block min-w-0">
                    <div className="truncate text-14 font-medium text-[var(--color-text-primary)]">
                      {g.name}
                    </div>
                  </Tooltip>
                  <div className="mt-0.5 truncate text-12 text-[var(--color-text-tertiary)]">
                    {groupSubtitle(g)}
                  </div>
                </div>
                {g.unread > 0 && (
                  <Tooltip content={`${g.unread} 条未读`} side="top">
                    <span className="inline-flex min-w-[18px] shrink-0 items-center justify-center rounded-full bg-[var(--color-error)] px-1.5 py-0.5 text-center text-11 font-semibold leading-none text-white">
                      {g.unread > 99 ? "99+" : g.unread}
                    </span>
                  </Tooltip>
                )}
              </div>
            ))
          )}
        </div>
        )}
      </div>

      {/* 智能体团队：独立滚动区，占满剩余高度；标题行可点击折叠/展开列表。 */}
      <div
        className={`mt-2 flex min-h-0 flex-col ${isTeamsCollapsed ? "shrink-0" : "flex-1"}`}
      >
        {/* 标题行为真折叠按钮（aria-expanded）；「返回团队列表」是仅在详情态出现的独立小按钮，
            置于折叠按钮之前，避免嵌套交互。 */}
        <div className="flex shrink-0 items-center gap-1 px-2.5 py-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
          {hasOpenTeam && (
            <Tooltip content="返回团队列表" side="top">
              <button
                type="button"
                onClick={closeTeamSession}
                aria-label="返回团队列表"
                className="-ml-0.5 shrink-0 rounded-sm p-0.5 transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
              >
                <ChevronLeft size={12} />
              </button>
            </Tooltip>
          )}
          <button
            type="button"
            onClick={() => setIsTeamsCollapsed((v) => !v)}
            aria-expanded={!isTeamsCollapsed}
            className="-mx-0.5 flex min-w-0 flex-1 items-center rounded-sm py-0.5 text-left transition-colors hover:text-[var(--color-text-secondary)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
          >
            <ChevronRight
              size={12}
              className={`mr-0.5 shrink-0 transition-transform ${isTeamsCollapsed ? "" : "rotate-90"}`}
            />
            <span className="shrink-0">智能体团队</span>
            <span className="ml-1.5 inline-flex min-w-[16px] shrink-0 items-center justify-center rounded-full bg-[var(--color-bg-active)] px-1.5 py-0.5 text-center text-11 font-medium leading-none text-[var(--color-text-secondary)]">
              {total}
            </span>
          </button>
        </div>
        {!isTeamsCollapsed && (
        <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto custom-scrollbar">
          {loading ? (
            <div className="flex items-center gap-1.5 px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
              <Loader2 size={12} className="animate-spin" /> 同步中...
            </div>
          ) : teams.length === 0 ? (
            <div className="px-3 py-2 text-12 text-[var(--color-text-tertiary)]">
              暂无智能体团队
            </div>
          ) : (
            teams.map((t) => {
              const status = runtimeStatus[t.id] ?? t.status;
              return (
                <div
                  key={t.id}
                  onClick={() => openTeamSession(t.id)}
                  className={`group mx-0.5 flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 transition-colors ${
                    currentView === "agent_team" && selectedTeamId === t.id
                      ? "bg-[var(--color-accent-subtle)]"
                      : "hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-accent-subtle)] text-13 font-semibold text-[var(--color-accent)]">
                    {t.name.slice(0, 1)}
                  </div>
                  <div className="min-w-0 flex-1">
                    <Tooltip content={t.name} variant="multiline" wrapperClassName="block min-w-0">
                      <div className="truncate text-14 font-medium text-[var(--color-text-primary)]">
                        {t.name}
                      </div>
                    </Tooltip>
                    <div className="mt-0.5 truncate text-12 text-[var(--color-text-tertiary)]">
                      {t.member_count ?? t.agent_configs?.length ?? 0} 个智能体 ·{" "}
                      {teamStatusLabel(status)}
                    </div>
                  </div>
                  <Tooltip content="删除团队" side="top">
                    <button
                      onClick={(e) => {
                        e.stopPropagation();
                        setDeleteTarget(t);
                      }}
                      className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] opacity-0 transition-all hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)] group-hover:opacity-100 focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]"
                      aria-label={`删除团队 ${t.name}`}
                    >
                      <Trash2 size={14} />
                    </button>
                  </Tooltip>
                </div>
              );
            })
          )}
          {!loading && hasMore && (
            /* w-full 与 mx-0.5 直接叠加会多出 4px 宽度（100% + 外边距），
               故外边距下沉到包裹层，按钮占满包裹层宽度。 */
            <div className="mx-0.5">
              <button
                onClick={() => void loadMore()}
                disabled={loadingMore}
                className="flex w-full items-center gap-1.5 rounded-sm px-2 py-1.5 text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)] disabled:cursor-not-allowed disabled:opacity-60"
              >
                <ChevronDown size={12} className="shrink-0" />
                {loadingMore ? "加载中…" : `加载更多（剩余 ${total - teams.length} 条）`}
              </button>
            </div>
          )}
        </div>
        )}
      </div>

      <CreateGroupModal
        isOpen={isCreateGroupOpen}
        onClose={() => setIsCreateGroupOpen(false)}
        onCreated={(group) => {
          void loadGroups();
          openGroupSession(group.id);
        }}
      />
      <CreateAgentTeamModal
        isOpen={isCreateTeamOpen}
        onClose={() => setIsCreateTeamOpen(false)}
        onCreated={handleTeamCreated}
      />

      <Modal
        isOpen={!!deleteTarget}
        onClose={() => setDeleteTarget(null)}
        title="确认删除"
        type="warning"
        message={`确定删除团队「${deleteTarget?.name ?? ""}」？此操作不可撤销。`}
        confirmText="确认"
        cancelText="取消"
        isLoading={deleting}
        onConfirm={confirmDelete}
      />
    </nav>
  );
}
