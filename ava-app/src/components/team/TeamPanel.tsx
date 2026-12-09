import { useEffect, useState } from "react";
import { Plus, Bot, Loader2, Send, Trash2, Users, Link2 } from "lucide-react";
import { a2aApi, AgentCard } from "../../api/a2a";
import { useToastStore } from "../../store/toastStore";
import { Tooltip } from "../common/Tooltip";

interface Colleague {
  id: string;
  cardUrl: string;
  endpoint?: string | null;
  card: AgentCard;
}

const STORAGE_KEY = "ava.team.colleagues";

function loadColleagues(): Colleague[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const arr = JSON.parse(raw) as Colleague[];
      if (Array.isArray(arr)) return arr;
    }
  } catch {
    /* ignore */
  }
  return [];
}

function persistColleagues(list: Colleague[]) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(list));
  } catch {
    /* ignore */
  }
}

/** Team 模式：同事群聊面板（基于 A2A 跨实例协作）。
 *
 * 通过后端 /v1/a2a/discover 发现远程实例的 AgentCard，加入同事列表；
 * 点击某位同事可展开委派任务（/v1/a2a/delegate），内联展示返回结果。
 */
export function TeamPanel() {
  const { addToast } = useToastStore();
  const [colleagues, setColleagues] = useState<Colleague[]>(loadColleagues);
  const [adding, setAdding] = useState(false);
  const [cardUrl, setCardUrl] = useState("");
  const [discovering, setDiscovering] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [taskText, setTaskText] = useState("");
  const [results, setResults] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<Record<string, boolean>>({});

  useEffect(() => {
    persistColleagues(colleagues);
  }, [colleagues]);

  const handleAdd = async () => {
    const url = cardUrl.trim();
    if (!url) {
      addToast("error", "输入有误", "请输入远程实例的 AgentCard URL。");
      return;
    }
    setDiscovering(true);
    try {
      const { card, endpoint } = await a2aApi.discover(url);
      setColleagues((prev) => [
        ...prev,
        {
          id: `${Date.now()}`,
          cardUrl: url,
          endpoint,
          card,
        },
      ]);
      setCardUrl("");
      setAdding(false);
      addToast("success", "已连接", `已发现实例「${card.name}」。`);
    } catch (err) {
      addToast("error", "连接失败", String(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleRemove = (id: string) => {
    setColleagues((prev) => prev.filter((c) => c.id !== id));
    setExpandedId((cur) => (cur === id ? null : cur));
  };

  const handleDelegate = async (c: Colleague) => {
    if (!c.endpoint) {
      addToast("error", "无法委派", "该实例未提供 A2A 端点。");
      return;
    }
    if (!taskText.trim()) {
      addToast("error", "输入有误", "请输入要委派的任务内容。");
      return;
    }
    setBusy((b) => ({ ...b, [c.id]: true }));
    try {
      const res = await a2aApi.delegate(c.endpoint, taskText.trim());
      setResults((r) => ({ ...r, [c.id]: res.result || "(无返回内容)" }));
      setTaskText("");
    } catch (err) {
      setResults((r) => ({ ...r, [c.id]: `委派失败：${err}` }));
    } finally {
      setBusy((b) => ({ ...b, [c.id]: false }));
    }
  };

  return (
    <nav className="mt-1 mb-3 flex-shrink-0 overflow-y-auto">
      <div className="grp-label flex items-center justify-between px-2.5 py-1 text-11 font-semibold text-[var(--color-text-tertiary)] tracking-wide">
        <span className="flex items-center gap-1.5">
          <Users size={12} /> 同事群聊 · A2A
        </span>
        <Tooltip content="添加远程实例" side="top">
          <button
            onClick={() => setAdding((v) => !v)}
            className="rounded p-0.5 text-[var(--color-text-tertiary)] hover:text-[var(--color-accent)]"
            aria-label="添加远程实例"
          >
            <Plus size={13} />
          </button>
        </Tooltip>
      </div>

      {adding && (
        <div className="mx-2 mb-2 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-2">
          <div className="mb-1.5 flex items-center gap-1.5 text-11 text-[var(--color-text-tertiary)]">
            <Link2 size={12} /> AgentCard URL
          </div>
          <input
            value={cardUrl}
            onChange={(e) => setCardUrl(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && handleAdd()}
            placeholder="http://host:8765/.well-known/agent-card.json"
            className="mb-1.5 h-7 w-full rounded border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 font-mono text-11 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
          />
          <div className="flex justify-end gap-1.5">
            <button
              onClick={() => setAdding(false)}
              className="rounded px-2 py-1 text-11 text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-settings-soft)]"
            >
              取消
            </button>
            <button
              onClick={handleAdd}
              disabled={discovering}
              className="inline-flex items-center gap-1 rounded bg-[var(--color-accent)] px-2 py-1 text-11 font-semibold text-[var(--color-text-on-accent)] disabled:opacity-50"
            >
              {discovering ? <Loader2 size={11} className="animate-spin" /> : <Plus size={11} />}
              连接
            </button>
          </div>
        </div>
      )}

      {colleagues.length === 0 && !adding ? (
        <div className="px-3 py-6 text-center text-12 text-[var(--color-text-tertiary)]">
          通过 A2A 连接其他 Ava 实例
          <br />
          点击右上角 + 添加同事
        </div>
      ) : (
        <div className="space-y-1 px-1.5">
          {colleagues.map((c) => (
            <div key={c.id} className="rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)]">
              <div
                className="flex cursor-pointer items-center gap-2 px-2 py-1.5"
                onClick={() => setExpandedId((cur) => (cur === c.id ? null : c.id))}
              >
                <div className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                  <Bot size={13} />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-12 font-semibold text-[var(--color-text-primary)]">
                    {c.card.name}
                  </div>
                  <div className="truncate text-11 text-[var(--color-text-tertiary)]">
                    {c.endpoint || "无 A2A 端点"}
                  </div>
                </div>
                <Tooltip content="移除" side="top" wrapperClassName="inline-flex shrink-0">
                  <button
                    onClick={(e) => {
                      e.stopPropagation();
                      handleRemove(c.id);
                    }}
                    className="rounded p-0.5 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)]"
                    aria-label="移除"
                  >
                    <Trash2 size={12} />
                  </button>
                </Tooltip>
              </div>

              {expandedId === c.id && (
                <div className="border-t border-[var(--color-border-subtle)] p-2">
                  {c.card.description && (
                    <p className="mb-2 text-11 text-[var(--color-text-tertiary)]">{c.card.description}</p>
                  )}
                  <textarea
                    value={taskText}
                    onChange={(e) => setTaskText(e.target.value)}
                    rows={2}
                    placeholder="输入要委派的任务…"
                    className="mb-1.5 w-full resize-none rounded border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 py-1 text-11 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                  />
                  <div className="flex justify-end">
                    <button
                      onClick={() => handleDelegate(c)}
                      disabled={busy[c.id]}
                      className="inline-flex items-center gap-1 rounded bg-[var(--color-accent)] px-2.5 py-1 text-11 font-semibold text-[var(--color-text-on-accent)] disabled:opacity-50"
                    >
                      {busy[c.id] ? <Loader2 size={11} className="animate-spin" /> : <Send size={11} />}
                      委派
                    </button>
                  </div>
                  {results[c.id] !== undefined && (
                    <div className="mt-2 rounded bg-[var(--color-bg-settings-soft)] p-2 text-11 text-[var(--color-text-secondary)]">
                      {results[c.id]}
                    </div>
                  )}
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </nav>
  );
}
