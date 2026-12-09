// 历史归档设置页：已归档会话的查看、恢复与彻底删除。
//
// 对齐 dsh 的两段式删除语义：侧边栏「归档」只写标记（数据完整保留、可恢复），
// 本页的「彻底删除」才是不可逆操作——归档是用户确认想彻底删除的前置步骤。

import { useCallback, useEffect, useMemo, useState } from "react";
import { Archive, ArchiveRestore, Loader2, Search, Trash2 } from "lucide-react";
import { sessionsApi, type SessionDto } from "../../../api/sessions";
import { useToastStore } from "../../../store/toastStore";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";

/** 归档时间（毫秒时间戳字符串）→ 本地可读时间。 */
function formatArchivedAt(raw?: string): string {
  if (!raw) return "";
  const time = /^\d+$/.test(raw) ? Number(raw) : new Date(raw).getTime();
  if (Number.isNaN(time)) return "";
  return new Date(time).toLocaleString();
}

/** 工作空间路径 → 末段目录名（列表副标题展示）。 */
function workspaceLabel(path: string): string {
  const parts = path.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export function ArchiveSettings() {
  const { addToast } = useToastStore();
  const [items, setItems] = useState<SessionDto[]>([]);
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState("");
  /** 待彻底删除的目标（二次确认弹窗）。 */
  const [deleting, setDeleting] = useState<SessionDto | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      setItems(await sessionsApi.archived());
    } catch (err) {
      addToast("error", "加载失败", String(err));
    } finally {
      setLoading(false);
    }
  }, [addToast]);

  useEffect(() => {
    void load();
  }, [load]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (s) =>
        s.title.toLowerCase().includes(q) ||
        s.workspace_path.toLowerCase().includes(q) ||
        s.id.toLowerCase().includes(q),
    );
  }, [items, query]);

  const restore = async (session: SessionDto) => {
    setBusyId(session.id);
    try {
      await sessionsApi.unarchive(session.id);
      setItems((prev) => prev.filter((s) => s.id !== session.id));
      addToast("success", "已恢复", `「${session.title}」已回到会话列表`);
    } catch (err) {
      addToast("error", "恢复失败", String(err));
    } finally {
      setBusyId(null);
    }
  };

  const confirmDelete = async () => {
    if (!deleting) return;
    const target = deleting;
    setBusyId(target.id);
    try {
      await sessionsApi.delete(target.id);
      setItems((prev) => prev.filter((s) => s.id !== target.id));
      addToast("success", "已彻底删除", `「${target.title}」的聊天记录已移除`);
    } catch (err) {
      addToast("error", "删除失败", String(err));
    } finally {
      setBusyId(null);
      setDeleting(null);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* 头部 */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)]">
            <Archive size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">历史归档</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              归档会话的聊天记录完整保留，可随时恢复；彻底删除不可撤销
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-4">
          {/* 搜索行 */}
          <div className="flex items-center gap-2">
            <div className="relative flex-1">
              <Search
                size={15}
                className="absolute left-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
              />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="搜索归档会话（标题 / 工作空间 / ID）"
                className="h-9 w-full field pl-9 pr-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
              />
            </div>
            <span className="shrink-0 text-xs text-[var(--color-text-tertiary)]">
              共 {items.length} 个归档会话
            </span>
          </div>

          {/* 列表 */}
          {loading ? (
            <div className="surface-panel surface-border-default p-8 text-center text-sm text-[var(--color-text-tertiary)]">
              <Loader2 size={16} className="mx-auto mb-2 animate-spin" />
              加载中…
            </div>
          ) : filtered.length === 0 ? (
            <div className="surface-panel surface-border-default p-8 text-center">
              <Archive size={24} className="mx-auto mb-2 text-[var(--color-text-tertiary)]" />
              <p className="text-sm text-[var(--color-text-secondary)]">
                {query ? "没有匹配的归档会话" : "暂无归档会话"}
              </p>
              <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
                在侧边栏会话行点击「归档」即可把会话移到这里
              </p>
            </div>
          ) : (
            <ul className="space-y-2">
              {filtered.map((s) => (
                <li
                  key={s.id}
                  className="flex items-start gap-3 surface-panel surface-border-default p-4"
                >
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-semibold text-[var(--color-text-primary)]">
                      {s.title || "新会话"}
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-[var(--color-text-tertiary)]">
                      <span className="truncate">{workspaceLabel(s.workspace_path)}</span>
                      <span className="tabular-nums">归档于 {formatArchivedAt(s.archived_at)}</span>
                      <span className="truncate font-mono opacity-70">{s.id}</span>
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    <Tooltip content="恢复会话" side="top">
                      <button
                        onClick={() => void restore(s)}
                        disabled={busyId === s.id}
                        className="inline-flex items-center gap-1.5 rounded-sm border border-[var(--color-border-default)] px-2.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
                      >
                        {busyId === s.id ? (
                          <Loader2 size={13} className="animate-spin" />
                        ) : (
                          <ArchiveRestore size={13} />
                        )}
                        恢复
                      </button>
                    </Tooltip>
                    <Tooltip content="彻底删除（不可撤销）" side="top">
                      <button
                        onClick={() => setDeleting(s)}
                        disabled={busyId === s.id}
                        className="inline-flex items-center gap-1.5 rounded-sm border border-[var(--color-border-default)] px-2.5 py-1.5 text-xs font-semibold text-[var(--color-error)] transition-colors hover:bg-[var(--color-error-subtle)] disabled:opacity-50"
                      >
                        <Trash2 size={13} />
                        彻底删除
                      </button>
                    </Tooltip>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>

      <Modal
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        title="彻底删除会话"
        type="error"
        message={
          deleting
            ? `「${deleting.title}」的聊天记录将被永久移除，此操作不可撤销。确定继续吗？`
            : ""
        }
        confirmText="彻底删除"
        cancelText="取消"
        isLoading={busyId !== null}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}
