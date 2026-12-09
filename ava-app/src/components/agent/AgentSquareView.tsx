import { useEffect, useMemo, useState } from "react";
import { Bot, Plus, Search } from "lucide-react";
import { agentsApi } from "../../api/agents";
import { sessionsApi } from "../../api/sessions";
import { useChatStore } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { AgentCard } from "./AgentCard";
import { AgentDetailModal } from "./AgentDetailModal";
import { AgentFormModal } from "./AgentFormModal";
import { EMPTY_INPUT } from "./agentInput";
import type { DomainOption } from "./DomainCombo";
import type { AgentDef, AgentDetail, AgentInput } from "../../types/agent";

export function AgentSquareView() {
  const { addToast } = useToastStore();
  const { currentSessionId, createNewSession } = useChatStore();
  const [agents, setAgents] = useState<AgentDef[]>([]);
  const [loading, setLoading] = useState(true);
  const [detail, setDetail] = useState<AgentDetail | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [search, setSearch] = useState("");
  const [domainFilter, setDomainFilter] = useState("全部");
  /** 「我的」开关：仅看自建智能体（非 builtin：广场自建 user + 工作区 project），可与领域叠加 */
  const [mineOnly, setMineOnly] = useState(false);
  /** 待删除智能体（统一 Modal 确认；原生 window.confirm 在 Tauri WebView2 中被抑制会导致未确认即删除） */
  const [deleting, setDeleting] = useState<AgentDef | null>(null);
  const [deletingBusy, setDeletingBusy] = useState(false);

  const load = async () => {
    setLoading(true);
    try {
      setAgents(await agentsApi.list());
    } catch (err) {
      addToast("error", "加载失败", String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ① 领域选项：从智能体 domain 动态归纳去重 + 计数（筛选 chips 与编辑下拉同源）
  const domainOptions = useMemo<DomainOption[]>(() => {
    const counts = new Map<string, number>();
    agents.forEach((a) => {
      if (a.domain) counts.set(a.domain, (counts.get(a.domain) ?? 0) + 1);
    });
    return [...counts.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([name, count]) => ({ name, count }));
  }, [agents]);

  // 领域 chips、「我的」开关与搜索叠加过滤
  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return agents.filter((a) => {
      if (mineOnly && a.source === "builtin") return false;
      if (domainFilter !== "全部" && a.domain !== domainFilter) return false;
      if (!q) return true;
      return [a.agent_name, a.agent_role, a.agent_background, a.domain ?? ""]
        .join(" ")
        .toLowerCase()
        .includes(q);
    });
  }, [agents, search, domainFilter, mineOnly]);

  const openDetail = async (type: string) => {
    try {
      setDetail(await agentsApi.get(type));
    } catch (err) {
      addToast("error", "加载失败", String(err));
    }
  };

  /** ③ 查看即编辑：详情弹窗保存（agentsApi.update），成功后回填详情并刷新列表。 */
  const handleDetailSave = async (input: AgentInput) => {
    if (!detail) return;
    try {
      await agentsApi.update(detail.agent_type, input);
      addToast("success", "已更新", `智能体「${input.agent_name}」已更新`);
      const [fresh] = await Promise.all([agentsApi.get(detail.agent_type), load()]);
      setDetail(fresh);
    } catch (err) {
      addToast("error", "更新失败", String(err));
      throw err; // 弹窗保持编辑态便于修正
    }
  };

  const handleCreate = async (input: AgentInput) => {
    await agentsApi.create(input);
    addToast("success", "已创建", `智能体「${input.agent_name}」已创建`);
    setShowForm(false);
    await load();
  };

  // 删除走统一确认对话框：删除入口仅打开 Modal，用户确认后才真正执行删除。
  const startDelete = (a: AgentDef) => setDeleting(a);

  const confirmDelete = async () => {
    const a = deleting;
    if (!a) return;
    setDeletingBusy(true);
    try {
      await agentsApi.remove(a.agent_type);
      addToast("success", "已删除", `智能体「${a.agent_name}」已删除`);
      setDetail(null);
      setDeleting(null);
      await load();
    } catch (err) {
      addToast("error", "删除失败", String(err));
      setDeleting(null);
    } finally {
      setDeletingBusy(false);
    }
  };

  /** 「使用」：确保有会话 → 切换 agent → 跳转对话。 */
  const handleUse = async (a: AgentDef) => {
    try {
      let sessionId = currentSessionId;
      if (!sessionId) {
        await createNewSession();
        sessionId = useChatStore.getState().currentSessionId;
      }
      if (!sessionId) {
        addToast("error", "使用失败", "无法创建会话");
        return;
      }
      await sessionsApi.setAgent(sessionId, a.agent_type);
      // 即时刷新切换器回显（若切的是当前会话；agent_switched 事件兜底）。
      void useChatStore.getState().loadActiveAgent(sessionId);
      addToast("success", "已切换", `当前会话已切换为「${a.agent_name}」`);
      useAppViewStore.getState().setCurrentView("chat");
    } catch (err) {
      addToast("error", "使用失败", String(err));
    }
  };

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center text-[var(--color-text-tertiary)]">
        加载中…
      </div>
    );
  }

  return (
    <div className="h-full overflow-y-auto custom-scrollbar">
      {/* 头部：与插件中心/智能体编排保持一致 */}
      <div className="flex items-start gap-4 px-8 pt-7">
        <div>
          <h1 className="text-22 font-semibold tracking-tight text-[var(--color-text-primary)]">智能体广场</h1>
          {/* UX 报告 V7：短文案避免 960px 窄头部下「独一无二」四字成语折行破词 */}
          <p className="mt-1.5 text-13 text-[var(--color-text-secondary)]">
            从各领域精选即用的 AI 专家，也可亲手打造专属智能体
          </p>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-2.5">
          <div className="search-bar w-[280px]">
            <Search size={15} />
            <input value={search} onChange={(e) => setSearch(e.target.value)} placeholder="搜索智能体…" />
          </div>
          <button className="btn btn-primary" onClick={() => setShowForm(true)}>
            <Plus size={14} /> 创建智能体
          </button>
        </div>
      </div>

      {/* ① 筛选 chips：「我的」（开关，可叠加领域）+ 全部（重置）+ 各领域（计数），与搜索叠加 */}
      {agents.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 px-8 pt-4">
          <button
            className={`chip ${mineOnly ? "active" : ""}`}
            onClick={() => setMineOnly((m) => !m)}
          >
            我的<span className="c">{agents.filter((a) => a.source !== "builtin").length}</span>
          </button>
          <button
            className={`chip ${!mineOnly && domainFilter === "全部" ? "active" : ""}`}
            onClick={() => {
              setMineOnly(false);
              setDomainFilter("全部");
            }}
          >
            全部<span className="c">{agents.length}</span>
          </button>
          {domainOptions.map((d) => (
            <button
              key={d.name}
              className={`chip ${domainFilter === d.name ? "active" : ""}`}
              onClick={() => setDomainFilter(d.name)}
            >
              {d.name}
              <span className="c">{d.count}</span>
            </button>
          ))}
        </div>
      )}

      {/* 卡片区：通铺全宽，两侧不留额外空白 */}
      <div className="px-8 pb-10 pt-4">
        <div className="card-grid">
          {filtered.map((a) => (
            <AgentCard
              key={a.agent_type}
              agent={a}
              onUse={() => handleUse(a)}
              onDetail={() => openDetail(a.agent_type)}
              onDelete={() => startDelete(a)}
            />
          ))}
          {filtered.length === 0 && (
            <div className="empty-state col-span-full">
              <div className="es-ico">
                <Bot size={20} />
              </div>
              <div className="es-title">{agents.length === 0 ? "暂无智能体" : "未找到匹配的智能体"}</div>
              <div className="es-sub">
                {agents.length === 0 ? "创建并发布可复用的专家智能体" : "调整筛选条件或搜索关键词"}
              </div>
            </div>
          )}
        </div>
      </div>

      {showForm && (
        <AgentFormModal
          initial={EMPTY_INPUT}
          domains={domainOptions}
          title="创建智能体"
          onClose={() => setShowForm(false)}
          onSave={handleCreate}
        />
      )}

      {detail && (
        <AgentDetailModal
          detail={detail}
          domains={domainOptions}
          onClose={() => setDetail(null)}
          onUse={() => handleUse(detail)}
          onSave={handleDetailSave}
          onDelete={() => startDelete(detail)}
        />
      )}

      {/* 删除确认：app 统一对话框（warning 红色确认键），确认后才执行删除 */}
      <Modal
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        title="删除智能体"
        type="warning"
        message={`确认删除智能体「${deleting?.agent_name ?? ""}」？`}
        confirmText="删除"
        isLoading={deletingBusy}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}
