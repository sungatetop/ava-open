// 编排会话列表视图：卡片网格 + 搜索 + 删除确认（前端 Modal）。
// 删除按钮遵循用户偏好：无边框、克制、非胶囊样式。

import { useEffect, useRef, useState } from "react";
import { AlertCircle, ArrowRight, FileUp, GitGraph, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import { useOrchestrationStore } from "../../store/orchestrationStore";
import { useToastStore } from "../../store/toastStore";
import type { SessionStatus, SessionSummary } from "../../types/orchestration";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";

interface SessionListProps {
  onSelect: (session: SessionSummary) => void;
  onCreate: (name: string, description?: string) => void;
  /** 导入 DSL 文件内容（YAML 文本；校验失败由调用方 toast 后端文案）。 */
  onImport: (content: string) => void;
}

/** 状态 → 彩点色（对齐团队页口径：running 绿脉冲 / 琥珀等待系 / 失败红 / 完成 accent）。 */
const STATUS_META: Record<SessionStatus, { color: string; ping?: boolean }> = {
  idle: { color: "var(--color-text-quaternary)" },
  running: { color: "var(--tone-green)", ping: true },
  completed: { color: "var(--color-accent)" },
  failed: { color: "var(--color-error)" },
  interrupted: { color: "var(--tone-amber)" },
  partial_succeeded: { color: "var(--tone-amber)" },
  awaiting_input: { color: "var(--tone-amber)" },
};

function statusText(status: SessionStatus): string {
  switch (status) {
    case "running":
      return "运行中";
    case "completed":
      return "已完成";
    case "failed":
      return "失败";
    case "interrupted":
      return "已中断";
    case "partial_succeeded":
      return "部分成功";
    case "awaiting_input":
      return "等待输入";
    default:
      return "待启动";
  }
}

function formatDate(dateStr: string): string {
  try {
    const date = new Date(dateStr);
    return `${date.toLocaleDateString()} ${date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
  } catch {
    return dateStr;
  }
}

export function SessionList({ onSelect, onCreate, onImport }: SessionListProps) {
  const { sessions, isLoading, error, fetchSessions, deleteSession, fetchNodeMetadata } =
    useOrchestrationStore();
  const addToast = useToastStore((s) => s.addToast);
  const [searchQuery, setSearchQuery] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [createName, setCreateName] = useState("");
  const [createDescription, setCreateDescription] = useState("");
  const fileInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    void fetchSessions();
    void fetchNodeMetadata();
  }, [fetchSessions, fetchNodeMetadata]);

  const filtered = sessions.filter((s) =>
    s.name.toLowerCase().includes(searchQuery.toLowerCase()),
  );

  const handleDelete = async () => {
    if (!deleteTarget) return;
    await deleteSession(deleteTarget);
    setDeleteTarget(null);
    addToast("success", "已删除", "编排工作流已删除。");
  };

  // 打开新建命名弹窗并预填默认名称。
  const handleOpenCreate = () => {
    setCreateName(`编排 ${new Date().toLocaleString()}`);
    setCreateDescription("");
    setCreateOpen(true);
  };

  const handleConfirmCreate = () => {
    if (!createName.trim()) {
      addToast("warning", "名称不能为空", "请输入编排工作流名称。");
      return;
    }
    setCreateOpen(false);
    const description = createDescription.trim();
    onCreate(createName, description || undefined);
  };

  // 读取导入文件为文本后交给调用方（校验与跳转在 OrchestrationView 处理）。
  const handleImportFile = async (file: File) => {
    try {
      onImport(await file.text());
    } catch {
      addToast("error", "读取文件失败", "无法读取所选文件内容。");
    }
  };

  return (
    <div className="flex h-full flex-col bg-[var(--color-bg-settings)]">
      {/* 头部 */}
      <div className="flex shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-6 py-4">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <GitGraph size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">智能体编排</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              通过可视化流程图编排多个智能体协作完成复杂任务
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Tooltip content="刷新" side="bottom">
            <button
              onClick={() => void fetchSessions()}
              aria-label="刷新"
              className="surface-row p-2 text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)]"
            >
              <RefreshCw size={16} className={isLoading ? "animate-spin" : ""} />
            </button>
          </Tooltip>
          {/* 导入 DSL：选文件 → 读文本 → 后端校验并创建新编排 */}
          <Tooltip content="导入 DSL 文件（.yml/.yaml）" side="bottom">
            <button
              onClick={() => fileInputRef.current?.click()}
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-2 text-sm font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)]"
            >
              <FileUp size={15} />
              导入
            </button>
          </Tooltip>
          <input
            ref={fileInputRef}
            type="file"
            accept=".yml,.yaml,text/yaml,application/x-yaml"
            className="hidden"
            onChange={(e) => {
              const file = e.target.files?.[0];
              e.target.value = "";
              if (file) void handleImportFile(file);
            }}
          />
          <button
            onClick={handleOpenCreate}
            className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3.5 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
          >
            <Plus size={15} />
            新建工作流
          </button>
        </div>
      </div>

      {/* 搜索 */}
      <div className="shrink-0 px-6 pt-4">
        <div className="flex items-center gap-2 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-3 py-2">
          <Search size={15} className="text-[var(--color-text-tertiary)]" />
          <input
            type="text"
            placeholder="搜索编排工作流…"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            className="flex-1 border-none bg-transparent text-sm text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
          />
        </div>
      </div>

      {/* 卡片网格 */}
      <div className="flex-1 overflow-y-auto p-6 pt-4">
        {isLoading && sessions.length === 0 ? (
          <div className="flex h-64 flex-col items-center justify-center gap-3">
            <div className="h-8 w-8 animate-spin rounded-full border-2 border-[var(--color-border-default)] border-t-[var(--color-accent)]" />
            <p className="text-xs text-[var(--color-text-tertiary)]">加载中…</p>
          </div>
        ) : error && sessions.length === 0 ? (
          <div className="flex h-80 flex-col items-center justify-center gap-3 rounded-lg border-2 border-dashed border-[var(--color-border-subtle)]">
            <div className="flex h-14 w-14 items-center justify-center rounded-lg bg-[var(--color-error-subtle)] text-[var(--color-error)]">
              <AlertCircle size={26} />
            </div>
            <h3 className="text-base font-semibold text-[var(--color-text-primary)]">加载失败</h3>
            <p className="max-w-xs text-center text-xs text-[var(--color-text-tertiary)]">{error}</p>
            <button
              onClick={() => void fetchSessions()}
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)]"
            >
              <RefreshCw size={14} />
              重试
            </button>
          </div>
        ) : filtered.length === 0 ? (
          <div className="empty-state">
            <div className="es-ico">
              <GitGraph size={20} />
            </div>
            <div className="es-title">暂无编排工作流</div>
            <div className="es-sub max-w-xs">创建一个可视化流程，编排多个智能体协作解决复杂任务。</div>
            <button
              onClick={handleOpenCreate}
              className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <Plus size={15} />
              立即创建
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-5">
            {filtered.map((session) => {
              const st = STATUS_META[session.status];
              return (
                <div
                  key={session.id}
                  role="button"
                  tabIndex={0}
                  onClick={() => void onSelect(session)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      void onSelect(session);
                    }
                  }}
                  className="group flex cursor-pointer flex-col gap-2.5 surface-card transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-accent)]/40"
                >
                  <div className="flex items-start gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-sm font-semibold text-[var(--color-text-primary)]">
                          {session.name}
                        </span>
                        {/* 已发布徽标：仅背景色，克制表达 */}
                        {session.publish && (
                          <Tooltip
                            content={`已发布 v${session.publish.version} · ${session.publish.published_at}`}
                            variant="multiline"
                            side="top"
                          >
                            <span className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1.5 py-px text-10 font-semibold text-[var(--color-accent)]">
                              v{session.publish.version}
                            </span>
                          </Tooltip>
                        )}
                      </div>
                      {/* 状态行：彩点 + 着色文本 · 更新时间 */}
                      <div className="mt-0.5 flex items-center gap-1.5 text-11">
                        <span className="relative flex h-1.5 w-1.5 shrink-0">
                          {st.ping && (
                            <span
                              className="absolute inline-flex h-full w-full animate-ping rounded-full opacity-75"
                              style={{ background: st.color }}
                            />
                          )}
                          <span
                            className="relative inline-flex h-1.5 w-1.5 rounded-full"
                            style={{ background: st.color }}
                          />
                        </span>
                        <span className="font-semibold" style={{ color: st.color }}>
                          {statusText(session.status)}
                        </span>
                        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                        <span className="truncate text-[var(--color-text-tertiary)]">
                          {formatDate(session.updated_at)}
                        </span>
                      </div>
                    </div>
                    {/* hover / focus 淡入操作组 */}
                    <div className="flex shrink-0 translate-x-0.5 items-center gap-1 opacity-0 transition-all group-hover:translate-x-0 group-hover:opacity-100 group-focus-within:translate-x-0 group-focus-within:opacity-100">
                      <Tooltip content="删除工作流" side="top">
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            setDeleteTarget(session.id);
                          }}
                          aria-label={`删除工作流 ${session.name}`}
                          className="flex h-[26px] w-[26px] items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
                        >
                          <Trash2 size={13} />
                        </button>
                      </Tooltip>
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          void onSelect(session);
                        }}
                        className="inline-flex items-center gap-1 rounded-md bg-[var(--color-accent)] px-2 py-1 text-11 font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
                      >
                        打开
                        <ArrowRight size={11} />
                      </button>
                    </div>
                  </div>
                  {session.description && (
                    <p className="line-clamp-2 text-11 leading-relaxed text-[var(--color-text-tertiary)]">
                      {session.description}
                    </p>
                  )}
                  {/* meta：点分隔一行 */}
                  <div className="mt-auto flex flex-wrap items-center gap-x-1.5 gap-y-1 border-t border-[var(--color-border-subtle)] pt-2.5 text-11 text-[var(--color-text-tertiary)]">
                    <span>{session.node_count} 节点</span>
                    <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                    <span>{session.edge_count} 连线</span>
                    {session.agent_node_count > 0 && (
                      <>
                        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                        <span>{session.agent_node_count} 智能体</span>
                      </>
                    )}
                    {session.total_usage && session.total_usage.total_tokens > 0 && (
                      <>
                        <span className="h-0.5 w-0.5 shrink-0 rounded-full bg-[var(--color-text-quaternary)]" />
                        <span className="font-semibold tabular-nums text-[var(--color-text-secondary)]">
                          {session.total_usage.total_tokens.toLocaleString()} tokens
                        </span>
                      </>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 新建工作流命名 */}
      <Modal
        isOpen={createOpen}
        onClose={() => setCreateOpen(false)}
        onConfirm={handleConfirmCreate}
        title="新建编排工作流"
        type="prompt"
        confirmText="创建"
        cancelText="取消"
      >
        <div className="mb-1 text-12 text-[var(--color-text-secondary)]">
          为新的编排工作流命名，每个工作流拥有独立 ID 与配置。
        </div>
        <input
          autoFocus
          value={createName}
          onChange={(e) => setCreateName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") handleConfirmCreate();
          }}
          placeholder="输入工作流名称"
          maxLength={60}
          className="w-full field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
        />
        <div className="mb-1 mt-3 text-12 text-[var(--color-text-secondary)]">
          用途描述（可选）：说明该编排做什么、何时该调用它，供主智能体发现并调用时参考。
        </div>
        <textarea
          value={createDescription}
          onChange={(e) => setCreateDescription(e.target.value)}
          rows={3}
          placeholder="例如：对输入的图片进行质量点评并输出改进建议"
          maxLength={200}
          className="w-full resize-y field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
        />
      </Modal>

      {/* 删除确认 */}
      <Modal
        isOpen={deleteTarget !== null}
        onClose={() => setDeleteTarget(null)}
        onConfirm={handleDelete}
        title="确认删除编排工作流"
        type="warning"
        message="确定要删除这个工作流吗？删除后，所有的配置和历史执行数据都将无法恢复。"
        confirmText="立即删除"
        cancelText="取消"
      />
    </div>
  );
}
