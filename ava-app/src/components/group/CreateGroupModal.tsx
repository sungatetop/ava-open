// 发起同事群聊弹窗：填写群名 + 从广场选择成员实例。
import { useEffect, useState } from "react";
import { Search, Check, Loader2, Users } from "lucide-react";
import { Modal } from "../common/Modal";
import { a2aApi } from "../../api/a2a";
import { groupsApi } from "../../api/groups";
import { useToastStore } from "../../store/toastStore";
import type { SquarePeer } from "../../types/group";

interface Props {
  isOpen: boolean;
  onClose: () => void;
  onCreated?: (group: { id: string; name: string }) => void;
}

export function CreateGroupModal({ isOpen, onClose, onCreated }: Props) {
  const { addToast } = useToastStore();
  const [name, setName] = useState("");
  const [keyword, setKeyword] = useState("");
  const [peers, setPeers] = useState<SquarePeer[]>([]);
  const [selected, setSelected] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!isOpen) return;
    setName("");
    setKeyword("");
    setSelected([]);
    setLoading(true);
    a2aApi
      .peers()
      .then(({ peers: list }) => setPeers(list ?? []))
      .catch(() => {
        addToast("error", "拉取广场实例失败", "未连接广场服务，暂时无法获取可用实例。请确认广场已启动并重新打开此弹窗。");
        setPeers([]);
      })
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen]);

  const filtered = peers.filter((p) => {
    if (!keyword.trim()) return true;
    const k = keyword.trim().toLowerCase();
    return (
      p.id.toLowerCase().includes(k) ||
      (p.card?.name ?? "").toLowerCase().includes(k)
    );
  });

  const toggle = (id: string) =>
    setSelected((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );

  const handleSubmit = async () => {
    if (!name.trim()) return;
    setSubmitting(true);
    try {
      const { group } = await groupsApi.create(
        name.trim(),
        selected,
      );
      addToast("success", "群聊已创建", `「${group.name}」已创建并发出邀请`);
      onCreated?.(group);
      onClose();
    } catch (err) {
      addToast("error", "创建失败", String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title="发起同事群聊"
      size="md"
      hideFooter
      closeOnBackdrop={!submitting}
    >
      <div className="space-y-4">
        <div>
          <label className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5">
            群名称
          </label>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="例如：产品方案讨论"
            autoFocus
            className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)]"
          />
        </div>

        <div>
          <div className="flex items-center justify-between mb-1.5">
            <label className="text-xs font-semibold text-[var(--color-text-secondary)]">
              邀请成员（来自广场实例）
            </label>
            <span className="text-11 text-[var(--color-text-tertiary)]">
              已选 {selected.length}
            </span>
          </div>
          <div className="relative mb-2">
            <Search
              size={14}
              className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-quaternary)]"
            />
            <input
              value={keyword}
              onChange={(e) => setKeyword(e.target.value)}
              placeholder="搜索实例名称…"
              className="w-full pl-8 pr-3 py-1.5 text-xs field-sm text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)]"
            />
          </div>

          <div className="max-h-56 overflow-y-auto custom-scrollbar border border-[var(--color-border-default)] rounded-md divide-y divide-[var(--color-border-subtle)]">
            {loading ? (
              <div className="flex items-center justify-center gap-1.5 py-8 text-xs text-[var(--color-text-tertiary)]">
                <Loader2 size={14} className="animate-spin" /> 正在拉取广场实例…
              </div>
            ) : filtered.length === 0 ? (
              <div className="flex flex-col items-center gap-1.5 py-8 text-xs text-[var(--color-text-tertiary)]">
                <Users size={18} />
                暂无可用实例（请确认广场连接与其它实例已注册）
              </div>
            ) : (
              filtered.map((p) => {
                const isSelected = selected.includes(p.id);
                // square 状态为小写 active/idle/busy/offline；active=WS 在线，
                // idle=已注册但 WS 未连（60s 心跳窗口内仍可触达）。
                const online = p.status === "active" || p.status === "idle";
                return (
                  <button
                    key={p.id}
                    onClick={() => toggle(p.id)}
                    className={`flex w-full items-center gap-2.5 px-3 py-2 text-left transition-colors ${
                      isSelected
                        ? "bg-[var(--color-accent-subtle)]"
                        : "hover:bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-[var(--color-bg-hover)] text-11 font-semibold text-[var(--color-text-secondary)]">
                      {(p.card?.name ?? p.id).slice(0, 1).toUpperCase()}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block text-xs font-semibold text-[var(--color-text-primary)] truncate">
                        {p.card?.name ?? p.id}
                      </span>
                      <span className="block text-11 text-[var(--color-text-tertiary)] truncate">
                        {p.card?.description || p.id}
                      </span>
                    </span>
                    <span
                      className={`shrink-0 text-11 ${
                        online ? "text-[var(--color-success)]" : "text-[var(--color-text-quaternary)]"
                      }`}
                    >
                      {online ? "在线" : "离线"}
                    </span>
                    {isSelected && (
                      <Check size={14} className="shrink-0 text-[var(--color-accent)]" />
                    )}
                  </button>
                );
              })
            )}
          </div>
        </div>

        {/* 底部操作 */}
        <div className="flex items-center justify-end gap-2 pt-3 border-t border-[var(--color-border-subtle)]">
          <button
            onClick={onClose}
            disabled={submitting}
            className="px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] border border-[var(--color-border-default)] rounded-sm transition-colors disabled:opacity-50"
          >
            取消
          </button>
          <button
            onClick={handleSubmit}
            disabled={submitting || !name.trim()}
            className="inline-flex items-center gap-1.5 px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
          >
            {submitting && <Loader2 size={14} className="animate-spin" />}
            创建群聊
          </button>
        </div>
      </div>
    </Modal>
  );
}
