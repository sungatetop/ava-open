import { useEffect, useRef, useState } from "react";
import {
  Scale,
  GraduationCap,
  Lightbulb,
  Users,
  Workflow,
  Plus,
  RefreshCw,
  Loader2,
  Search,
  Trash2,
  ArrowRight,
} from "lucide-react";
import { useAppViewStore } from "../../store/appViewStore";
import { useTeamRuntimeStore } from "../../store/teamRuntimeStore";
import { useTeamList } from "../../hooks/useTeamList";
import { teamStatusLabel, teamStatusMeta } from "../../utils/teamStatus";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import type { AgentTeam, AgentTeamStatus, AgentTeamType } from "../../types/agentTeam";
import { CreateAgentTeamModal } from "./CreateAgentTeamModal";
import { AgentTeamDetailView } from "./AgentTeamDetailView";

// 团队类型元数据：tone-subtle 底 + tone 色图标的色调分层（与智能体广场卡片语言对齐）
const TEAM_TYPE_META: Record<
  AgentTeamType,
  { label: string; icon: React.ReactNode; iconColor: string; tileBg: string }
> = {
  brainstorm: {
    label: "头脑风暴",
    icon: <Lightbulb size={18} />,
    iconColor: "var(--tone-amber)",
    tileBg: "var(--tone-amber-subtle)",
  },
  debate: {
    label: "结构化辩论",
    icon: <Scale size={18} />,
    iconColor: "var(--tone-blue)",
    tileBg: "var(--tone-blue-subtle)",
  },
  socratic: {
    label: "苏格拉底教学",
    icon: <GraduationCap size={18} />,
    iconColor: "var(--tone-green)",
    tileBg: "var(--tone-green-subtle)",
  },
  meeting: {
    label: "模拟会议",
    icon: <Users size={18} />,
    iconColor: "var(--color-accent)",
    tileBg: "var(--color-accent-subtle)",
  },
  collaboration: {
    label: "多智能体协作",
    icon: <Workflow size={18} />,
    iconColor: "var(--tone-violet)",
    tileBg: "var(--tone-violet-subtle)",
  },
};

/** 创建时间卡片展示（日期即可；ms 时间戳）。 */
function formatTeamDate(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function AgentTeamView() {
  const openTeamSession = useAppViewStore((s) => s.openTeamSession);
  const selectedTeamId = useAppViewStore((s) => s.selectedTeamId);
  const runtimeStatus = useTeamRuntimeStore((s) => s.runtimeStatus);
  const [search, setSearch] = useState("");
  // 服务端搜索：输入防抖后触发重新加载（重置 offset）。
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  const [isCreateOpen, setIsCreateOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<AgentTeam | null>(null);
  const [deleting, setDeleting] = useState(false);

  const { teams, total, loading, loadingMore, hasMore, refresh, loadMore, remove } =
    useTeamList({ search: debouncedSearch });

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedSearch(search), 300);
    return () => clearTimeout(timer);
  }, [search]);

  // 列表底部哨兵：进入视口自动加载下一页。
  useEffect(() => {
    if (loading || loadingMore || !hasMore) return;
    const el = sentinelRef.current;
    if (!el) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries[0].isIntersecting) void loadMore();
      },
      { rootMargin: "160px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [loading, loadingMore, hasMore, loadMore]);

  const confirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    const ok = await remove(deleteTarget);
    setDeleting(false);
    if (ok) setDeleteTarget(null);
  };

  return selectedTeamId ? (
    <AgentTeamDetailView teamId={selectedTeamId} />
  ) : (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--color-bg-app)] theme-transition">
      {/* Header */}
      <div className="flex shrink-0 items-center justify-between px-6 py-4 border-b border-[var(--color-border-subtle)]">
        <div>
          <h1 className="text-18 font-semibold text-[var(--color-text-primary)] tracking-tight">
            智能体团队
          </h1>
          <p className="mt-0.5 text-12 text-[var(--color-text-tertiary)]">
            多智能体仿真 · 自行构建不同运行模式的团队
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            onClick={() => void refresh()}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] border border-[var(--color-border-default)] rounded-sm transition-colors"
          >
            <RefreshCw size={14} />
            刷新
          </button>
          <button
            onClick={() => setIsCreateOpen(true)}
            className="inline-flex items-center gap-1.5 px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors"
          >
            <Plus size={14} />
            创建团队
          </button>
        </div>
      </div>

      {/* Search */}
      <div className="shrink-0 px-6 py-3">
        <div className="relative max-w-sm">
          <Search
            size={14}
            className="absolute left-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
          />
          <input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="搜索团队名称或任务主题…"
            aria-label="搜索团队"
            className="w-full pl-9 pr-3 py-2 text-sm field text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)]"
          />
        </div>
      </div>

      {/* List */}
      <div className="flex-1 overflow-y-auto px-6 pb-6 custom-scrollbar">
        {loading ? (
          <div className="flex items-center gap-2 py-10 text-sm text-[var(--color-text-tertiary)]">
            <Loader2 size={16} className="animate-spin" /> 同步中...
          </div>
        ) : teams.length === 0 ? (
          <div className="empty-state">
            <div className="es-ico">
              <Users size={20} />
            </div>
            <div className="es-title">
              {debouncedSearch.trim() ? "无匹配结果" : "暂无智能体团队"}
            </div>
            {!debouncedSearch.trim() && (
              <button
                onClick={() => setIsCreateOpen(true)}
                className="inline-flex items-center gap-1.5 px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors"
              >
                <Plus size={14} /> 立即创建
              </button>
            )}
          </div>
        ) : (
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
            {teams.map((t) => {
              const meta = TEAM_TYPE_META[t.team_type];
              const status = (runtimeStatus[t.id] ?? t.status) as AgentTeamStatus;
              const st = teamStatusMeta(status);
              return (
                <div
                  key={t.id}
                  role="button"
                  tabIndex={0}
                  onClick={() => openTeamSession(t.id)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      openTeamSession(t.id);
                    }
                  }}
                  className="group flex cursor-pointer flex-col gap-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-4 transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:border-[var(--color-accent)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent-muted)]"
                >
                  {/* 头部：色调图标 + 名称/类型 + hover 淡入操作 */}
                  <div className="flex items-start gap-3">
                    <div
                      className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm transition-transform group-hover:scale-105"
                      style={{ color: meta.iconColor, background: meta.tileBg }}
                    >
                      {meta.icon}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <Tooltip content={t.name} variant="multiline" wrapperClassName="block min-w-0 flex-1">
                          <span className="block w-full truncate text-13 font-semibold text-[var(--color-text-primary)]">
                            {t.name}
                          </span>
                        </Tooltip>
                        <div className="flex shrink-0 translate-x-0.5 items-center gap-1.5 opacity-0 transition-[opacity,transform] duration-[var(--duration-micro)] group-hover:translate-x-0 group-hover:opacity-100 group-focus-within:translate-x-0 group-focus-within:opacity-100">
                          <Tooltip content="删除团队" side="top">
                            <button
                              onClick={(e) => {
                                e.stopPropagation();
                                setDeleteTarget(t);
                              }}
                              className="flex h-[26px] w-[26px] items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
                              aria-label={`删除团队 ${t.name}`}
                            >
                              <Trash2 size={14} />
                            </button>
                          </Tooltip>
                          <button
                            onClick={(e) => {
                              e.stopPropagation();
                              openTeamSession(t.id);
                            }}
                            className="inline-flex h-6 items-center gap-1 rounded-sm bg-[var(--color-accent)] px-2.5 text-11 font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)]"
                            aria-label={`进入团队 ${t.name}`}
                          >
                            进入
                            <ArrowRight size={11} />
                          </button>
                        </div>
                      </div>
                      <p className="mt-0.5 text-12 text-[var(--color-text-secondary)]">
                        {meta.label} · {t.member_count ?? t.agent_configs?.length ?? 0} 个智能体
                      </p>
                    </div>
                  </div>
                  <p className="line-clamp-2 min-h-[2.5rem] text-12 leading-[1.55] text-[var(--color-text-tertiary)]">
                    {t.topic || "暂无任务主题"}
                  </p>
                  {/* 底部 meta：状态 / 成员 / 日期（点分隔） */}
                  <div className="mt-auto flex items-center gap-2 border-t border-[var(--color-border-subtle)] pt-2.5">
                    <span
                      className="flex shrink-0 items-center gap-1.5 text-11 font-medium"
                      style={{ color: st.color }}
                    >
                      <span className="relative flex h-1.5 w-1.5 shrink-0">
                        {st.ping && (
                          <span
                            className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-60"
                            style={{ background: st.color }}
                          />
                        )}
                        <span
                          className="relative inline-flex h-1.5 w-1.5 rounded-full"
                          style={{ background: st.color }}
                        />
                      </span>
                      {teamStatusLabel(status)}
                    </span>
                    <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                    <span className="whitespace-nowrap text-11 font-medium text-[var(--color-text-quaternary)]">
                      {t.member_count ?? t.agent_configs?.length ?? 0} 个智能体
                    </span>
                    {typeof t.created_at === "number" && t.created_at > 0 && (
                      <>
                        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                        <span className="whitespace-nowrap text-11 font-medium text-[var(--color-text-quaternary)]">
                          {formatTeamDate(t.created_at)}
                        </span>
                      </>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
        {!loading && teams.length < total && (
          <div ref={sentinelRef} className="flex justify-center py-3">
            {loadingMore && (
              <span className="inline-flex items-center gap-1.5 text-12 text-[var(--color-text-tertiary)]">
                <Loader2 size={12} className="animate-spin" /> 加载中…
              </span>
            )}
          </div>
        )}
      </div>

      <CreateAgentTeamModal
        isOpen={isCreateOpen}
        onClose={() => setIsCreateOpen(false)}
        onCreated={(team) => {
          const t = team as AgentTeam;
          if (t?.id) openTeamSession(t.id);
        }}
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
    </div>
  );
}
