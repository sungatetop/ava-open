import { useEffect, useMemo, useState } from "react";
import { Bot, Check, ChevronDown, Search, Store } from "lucide-react";
import { agentsApi } from "../../api/agents";
import type { AgentDef } from "../../types/agent";
import { useChatStore } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";

const AVATAR_BASE = "/avatars/";

/** 头像路径：avatar 存文件名（如 ai_engineer_ml.png），位于 public/avatars/。 */
function avatarUrl(a?: string | null): string | undefined {
  if (!a) return undefined;
  return a.startsWith("/") ? a : `${AVATAR_BASE}${a}`;
}

/** 小尺寸头像：有图用图，无图用首字符兜底（与广场卡片同风格）。 */
function AvatarImg({ src, name }: { src?: string; name: string }) {
  return src ? (
    <img src={src} alt={name} className="h-5 w-5 shrink-0 rounded-sm object-cover" />
  ) : (
    <div className="flex h-5 w-5 shrink-0 items-center justify-center rounded-sm bg-[var(--color-bg-input)] text-10 font-semibold text-[var(--color-accent)]">
      {name.slice(0, 1)}
    </div>
  );
}

/**
 * 输入区智能体切换器（会话主线程身份绑定）。
 * - pill：头像/图标 + 当前智能体名 + 下拉箭头，与相邻模型选择器同风格；
 * - popover：搜索 → 主智能体 Ava（选中勾）→ 专家智能体分组 → 空态 → 管理智能体广场入口；
 * - 数据源：agentsApi.list()（智能体广场）；选择动作走 chatStore.switchAgent（服务端持久化）。
 */
export function AgentSwitcher() {
  const currentSessionId = useChatStore((s) => s.currentSessionId);
  const activeAgent = useChatStore((s) => s.activeAgent);
  const switchAgent = useChatStore((s) => s.switchAgent);
  const setCurrentView = useAppViewStore((s) => s.setCurrentView);

  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [experts, setExperts] = useState<AgentDef[]>([]);

  // 展开时拉取专家列表（广场数据源；每次展开刷新以同步新增/删除）。
  useEffect(() => {
    if (!open) {
      setSearch("");
      return;
    }
    let cancelled = false;
    agentsApi
      .list()
      .then((list) => {
        if (!cancelled) setExperts(list);
      })
      .catch((err) => console.error("[agent-switcher] 加载专家列表失败:", err));
    return () => {
      cancelled = true;
    };
  }, [open]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return experts;
    return experts.filter((a) =>
      [a.agent_name, a.agent_role, a.agent_background, a.domain ?? ""]
        .join(" ")
        .toLowerCase()
        .includes(q),
    );
  }, [experts, search]);

  const currentName = activeAgent?.agentName ?? "Ava";
  const currentType = activeAgent?.agentType ?? null;

  const pick = (agentType: string | null) => {
    if (!currentSessionId) return;
    if (agentType !== currentType) {
      void switchAgent(currentSessionId, agentType);
    }
    setOpen(false);
  };

  return (
    <div className="relative">
      <Tooltip content="切换智能体（会话级绑定，下一轮对话生效）" side="top">
        <button
          onClick={() => setOpen((v) => !v)}
          aria-label="切换智能体"
          className={`input-tool-btn ${open ? "input-tool-btn-active" : ""}`}
        >
          {activeAgent?.avatar ? (
            <img
              src={avatarUrl(activeAgent.avatar)}
              alt={currentName}
              className="h-3.5 w-3.5 rounded-xs object-cover"
            />
          ) : (
            <Bot size={14} />
          )}
          <span className="input-tool-btn-label input-tool-btn-label-agent">{currentName}</span>
          <ChevronDown size={12} />
        </button>
      </Tooltip>
      {open && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setOpen(false)} />
      )}
      <PopoverPanel
        open={open}
        dir="up"
        className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-72 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition"
      >
            <div className="px-2.5 pb-1.5">
              <div className="relative">
                <Search size={12} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]" />
                <input
                  autoFocus
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="搜索智能体 / 角色 / 领域..."
                  className="w-full rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] py-1.5 pl-8 pr-2.5 text-11 font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                />
              </div>
            </div>
            <div className="max-h-64 overflow-y-auto custom-scrollbar">
              {/* 主智能体（默认） */}
              <button
                onClick={() => pick(null)}
                className={`flex w-full items-center gap-2 px-3 py-2 text-left text-12 transition-colors ${
                  currentType === null
                    ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                    : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                }`}
              >
                <Bot size={14} className="shrink-0" />
                <span className="min-w-0 flex-1">
                  <span className="font-semibold">Ava</span>
                  <span className="ml-1.5 text-11 text-[var(--color-text-tertiary)]">默认主智能体</span>
                </span>
                {currentType === null && <Check size={14} className="shrink-0" />}
              </button>

              {/* 专家智能体分组 */}
              <div className="border-t border-[var(--color-border-subtle)] pt-1">
                <div className="flex items-center gap-1.5 px-3 pt-1 pb-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
                  专家智能体
                  <span className="ml-auto opacity-60">{filtered.length}</span>
                </div>
                {filtered.length === 0 && (
                  <div className="px-3 py-2 text-11 text-[var(--color-text-tertiary)]">
                    {search ? "没有匹配的智能体" : "暂无专家智能体，可到智能体广场创建"}
                  </div>
                )}
                {filtered.map((a) => (
                  <button
                    key={a.agent_type}
                    onClick={() => pick(a.agent_type)}
                    className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors ${
                      currentType === a.agent_type
                        ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                        : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    <AvatarImg src={avatarUrl(a.avatar)} name={a.agent_name} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-semibold">{a.agent_name}</span>
                      {a.agent_role && (
                        <span className="block truncate text-11 text-[var(--color-text-tertiary)]">
                          {a.agent_role}
                        </span>
                      )}
                    </span>
                    {a.domain && (
                      <span className="shrink-0 rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-10 text-[var(--color-text-tertiary)]">
                        {a.domain}
                      </span>
                    )}
                    {currentType === a.agent_type && <Check size={14} className="shrink-0" />}
                  </button>
                ))}
              </div>
            </div>

            {/* 管理入口 */}
            <button
              onClick={() => {
                setOpen(false);
                setCurrentView("agent_square");
              }}
              className="mt-1 flex w-full items-center gap-2 border-t border-[var(--color-border-default)] px-3 py-2 text-left text-12 text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
            >
              <Store size={13} />
              管理智能体广场
            </button>
      </PopoverPanel>
    </div>
  );
}
