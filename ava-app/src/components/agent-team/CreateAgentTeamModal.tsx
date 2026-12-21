import { useEffect, useMemo, useState } from "react";
import { motion, AnimatePresence } from "framer-motion";
import {
  Wand2,
  X,
  ChevronLeft,
  ChevronRight,
  Check,
  Loader2,
  AlertTriangle,
  Search,
} from "lucide-react";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import {
  AGENT_TYPES,
  MODE_REQUIREMENTS,
  STEPS,
  TEAM_TYPES,
  recommendAgentRole,
  validateRoleComposition,
} from "./createAgentTeamMeta";
import { agentsApi } from "../../api/agents";
import { agentTeamsApi } from "../../api/agentTeams";
import { apiErrorMessage } from "../../api/client";
import { useToastStore } from "../../store/toastStore";
import { useChatStore } from "../../store/chatStore";
import {
  useChatModels,
  useModelCatalogStore,
} from "../../store/modelCatalogStore";
import type {
  AgentTeamAgentConfig,
  AgentTeamType,
  AgentTeamWorkdirMode,
  AgentType,
  CoordinationMode,
} from "../../types/agentTeam";
import type { AgentDef } from "../../types/agent";

interface Props {
  isOpen: boolean;
  onClose: () => void;
  onCreated?: (team: unknown) => void;
}

export function CreateAgentTeamModal({ isOpen, onClose, onCreated }: Props) {
  const { addToast } = useToastStore();

  // Step 1
  const [step, setStep] = useState(0);
  const [name, setName] = useState("");
  const [topic, setTopic] = useState("");
  const [teamType, setTeamType] = useState<AgentTeamType>("collaboration");
  // 团队归属工作区路径（默认当前工作区；空串 = 跟随当前激活工作区）。
  const [workspacePath, setWorkspacePath] = useState("");
  // 工作目录模式（ADR-007/013）：teams_subdir 缺省隔离；workspace_root 直连项目根，受运行互斥约束。
  const [workdirMode, setWorkdirMode] = useState<AgentTeamWorkdirMode>("teams_subdir");
  const workspaces = useChatStore((s) => s.workspaces);
  const currentWorkspaceId = useChatStore((s) => s.currentWorkspaceId);
  // 成员级模型覆盖下拉（ADR-013 D2）：chat 类模型目录，空 = 跟随默认。
  const chatModels = useChatModels();
  useEffect(() => {
    void useModelCatalogStore.getState().ensured().catch(() => {});
  }, []);

  // Step 2
  const [agentConfigs, setAgentConfigs] = useState<AgentTeamAgentConfig[]>([]);
  const [existingAgents, setExistingAgents] = useState<AgentDef[]>([]);
  const [generating, setGenerating] = useState(false);
  // 智能生成的成员数量（后端组队服务入参，2-8，默认 3）
  const [generateCount, setGenerateCount] = useState(3);
  // 角色校验是否已发生过用户操作（增删成员/生成/尝试下一步）：
  // 初始仅展示中性「模式要求」提示条，避免未操作先报错。
  const [compositionTouched, setCompositionTouched] = useState(false);
  // 广场智能体搜索
  const [agentSearch, setAgentSearch] = useState("");

  // Step 3
  const [coordinationMode, setCoordinationMode] =
    useState<CoordinationMode>("flat");
  const [maxTurns, setMaxTurns] = useState(10);
  const [leaderAgentId, setLeaderAgentId] = useState<string>("");

  const [submitting, setSubmitting] = useState(false);
  // 创建失败原因（inline error 常驻展示；toast 仅作瞬时提醒）
  const [submitError, setSubmitError] = useState<string | null>(null);

  // 打开时重置 + 加载智能体广场
  useEffect(() => {
    if (isOpen) {
      setStep(0);
      setName("");
      setTopic("");
      setTeamType("collaboration");
      setWorkspacePath("");
      setWorkdirMode("teams_subdir");
      setAgentConfigs([]);
      setCompositionTouched(false);
      setAgentSearch("");
      setCoordinationMode("flat");
      setMaxTurns(10);
      setLeaderAgentId("");
      setSubmitError(null);
      agentsApi
        .list()
        .then(setExistingAgents)
        .catch(() => setExistingAgents([]));
    }
  }, [isOpen]);

  const validationError = useMemo(
    () => validateRoleComposition(teamType, agentConfigs),
    [teamType, agentConfigs],
  );

  // 归属工作区默认取当前工作区（工作区列表可能晚于弹窗就绪，故在空值时补齐）。
  useEffect(() => {
    if (!isOpen || workspacePath) return;
    const current = workspaces.find((w) => w.id === currentWorkspaceId);
    if (current) setWorkspacePath(current.path);
  }, [isOpen, workspaces, currentWorkspaceId, workspacePath]);

  const handleNext = () => {
    if (step === 1) {
      if (validationError) {
        setCompositionTouched(true);
        addToast("warning", "角色组合不满足", validationError);
        return;
      }
      if (agentConfigs.length === 0) {
        addToast("warning", "尚未选择成员", "请先添加至少一名团队成员。");
        return;
      }
    }
    setSubmitError(null);
    setStep((s) => Math.min(s + 1, 2));
  };

  const handleBack = () => {
    setSubmitError(null);
    setStep((s) => Math.max(s - 1, 0));
  };

  /** 智能生成成员角色 */
  const handleGenerate = async () => {
    if (!topic.trim()) {
      addToast("warning", "请先填写任务主题", "智能生成需要基于任务主题。");
      return;
    }
    setGenerating(true);
    try {
      const generated = await agentTeamsApi.generateAgents(topic, teamType, generateCount);
      setAgentConfigs(generated);
      setCompositionTouched(true);
      addToast(
        "success",
        "已生成",
        `已生成 ${generated.length} 个智能体，已同步到智能体广场`,
      );
    } catch (err) {
      addToast("error", "生成失败", String(err));
    } finally {
      setGenerating(false);
    }
  };

  /** 从智能体广场选择已有智能体（按职能标签预填推荐角色） */
  const addExisting = (a: AgentDef) => {
    if (agentConfigs.some((c) => c.agent_id === a.agent_type)) return;
    setCompositionTouched(true);
    setAgentConfigs((prev) => [
      ...prev,
      {
        agent_id: a.agent_type,
        agent_name: a.agent_name,
        agent_type: recommendAgentRole(a.agent_role),
        background: a.agent_background,
      },
    ]);
  };

  const removeConfig = (agentId: string) => {
    setCompositionTouched(true);
    setAgentConfigs((prev) => prev.filter((c) => c.agent_id !== agentId));
  };

  const updateConfig = (agentId: string, patch: Partial<AgentTeamAgentConfig>) =>
    setAgentConfigs((prev) =>
      prev.map((c) => (c.agent_id === agentId ? { ...c, ...patch } : c)),
    );

  const handleSubmit = async () => {
    setSubmitting(true);
    setSubmitError(null);
    try {
      const team = await agentTeamsApi.create({
        name: name.trim(),
        topic: topic.trim(),
        team_type: teamType,
        coordination_mode: coordinationMode,
        agent_configs: agentConfigs,
        max_turns: maxTurns,
        workspace_path: workspacePath || undefined,
        workdir_mode: workdirMode,
        leader_agent_id:
          coordinationMode === "leader_driven" && leaderAgentId
            ? leaderAgentId
            : undefined,
      });
      addToast("success", "团队已创建", `团队「${name.trim()}」已创建`);
      onCreated?.(team);
      onClose();
    } catch (err) {
      // 提取服务端原因（去掉「请求失败（HTTP xxx）」壳），inline 常驻 + toast 瞬时提醒。
      const reason = apiErrorMessage(err).replace(/^请求失败（HTTP \d+）[:：]\s*/, "");
      setSubmitError(reason);
      addToast("error", "创建失败", reason);
    } finally {
      setSubmitting(false);
    }
  };

  // 广场智能体：搜索过滤 + 按职能分组
  const filteredAgents = useMemo(() => {
    const q = agentSearch.trim().toLowerCase();
    if (!q) return existingAgents;
    return existingAgents.filter((a) =>
      [a.agent_name, a.agent_role, a.agent_background]
        .join(" ")
        .toLowerCase()
        .includes(q),
    );
  }, [existingAgents, agentSearch]);

  const agentGroups = useMemo(() => {
    const map = new Map<string, AgentDef[]>();
    for (const a of filteredAgents) {
      const key = a.agent_role || "通用智能体";
      const list = map.get(key);
      if (list) list.push(a);
      else map.set(key, [a]);
    }
    return [...map.entries()];
  }, [filteredAgents]);

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title="创建智能体团队"
      size="xl"
      hideFooter
      closeOnBackdrop={!submitting}
    >
      {/* 步骤进度条 */}
      <div className="flex items-center gap-2 mb-5">
        {STEPS.map((label, i) => (
          <div key={label} className="flex items-center gap-2 flex-1">
            <div
              className={`flex items-center gap-1.5 text-xs font-semibold transition-colors ${
                i <= step
                  ? "text-[var(--color-accent)]"
                  : "text-[var(--color-text-tertiary)]"
              }`}
            >
              <span
                className={`w-5 h-5 rounded-full flex items-center justify-center border text-11 transition-colors ${
                  i < step
                    ? "bg-[var(--color-accent)] border-[var(--color-accent)] text-[var(--color-text-on-accent)]"
                    : i === step
                      ? "border-[var(--color-accent)] text-[var(--color-accent)]"
                      : "border-[var(--color-border-default)]"
                }`}
              >
                {i < step ? <Check size={11} /> : i + 1}
              </span>
              {label}
            </div>
            {i < STEPS.length - 1 && (
              <div
                className={`h-px flex-1 ${
                  i < step ? "bg-[var(--color-accent)]" : "bg-[var(--color-border-default)]"
                }`}
              />
            )}
          </div>
        ))}
      </div>

      <AnimatePresence mode="wait">
        <motion.div
          key={step}
          initial={{ opacity: 0, x: 16 }}
          animate={{ opacity: 1, x: 0 }}
          exit={{ opacity: 0, x: -16 }}
          transition={{ duration: 0.18 }}
        >
          {/* ===== Step 1 基础设置 ===== */}
          {step === 0 && (
            <div className="space-y-4">
              <div>
                <label
                  htmlFor="team-create-name"
                  className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                >
                  团队名称
                </label>
                <input
                  id="team-create-name"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="例如：产品方案评审团"
                  className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)]"
                />
              </div>
              <div>
                <label
                  htmlFor="team-create-workspace"
                  className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                >
                  归属工作区
                </label>
                <select
                  id="team-create-workspace"
                  value={workspacePath}
                  onChange={(e) => setWorkspacePath(e.target.value)}
                  className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
                >
                  <option value="">跟随当前工作区（默认）</option>
                  {workspaces.map((w) => (
                    <option key={w.id} value={w.path}>
                      {w.name} · {w.path}
                    </option>
                  ))}
                </select>
                <p className="mt-1 text-11 text-[var(--color-text-quaternary)]">
                  {workdirMode === "workspace_root" ? (
                    <>
                      团队直接读写{" "}
                      <span className="font-mono">
                        {(workspacePath || "当前工作区").replace(/[\\/]+$/, "")}
                      </span>{" "}
                      工作区根（不建子目录）；同一工作区同时仅允许一个此类团队运行。
                    </>
                  ) : (
                    <>
                      团队产物写入该工作区下的{" "}
                      <span className="font-mono">
                        {(workspacePath || "当前工作区").replace(/[\\/]+$/, "")}
                        {"/.teams/<团队ID>/"}
                      </span>
                    </>
                  )}
                </p>
              </div>
              <div>
                <div className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5">
                  工作目录模式
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                  {(
                    [
                      {
                        value: "teams_subdir",
                        label: "独立团队目录",
                        desc: "产物落 <工作区>/.teams/<团队>/，与项目文件隔离",
                      },
                      {
                        value: "workspace_root",
                        label: "直接工作空间",
                        desc: "不建子目录，直接读写项目工作区（同时仅允许一个运行）",
                      },
                    ] as { value: AgentTeamWorkdirMode; label: string; desc: string }[]
                  ).map((m) => {
                    const active = workdirMode === m.value;
                    return (
                      <button
                        key={m.value}
                        type="button"
                        onClick={() => setWorkdirMode(m.value)}
                        className={`p-3 rounded-md border text-left transition-colors ${
                          active
                            ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                            : "border-[var(--color-border-default)] bg-[var(--color-bg-input)] hover:bg-[var(--color-accent-subtle)]"
                        }`}
                      >
                        <div className="text-sm font-semibold text-[var(--color-text-primary)]">
                          {m.label}
                        </div>
                        <div className="text-xs text-[var(--color-text-secondary)] leading-snug">
                          {m.desc}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </div>
              <div>
                <label
                  htmlFor="team-create-topic"
                  className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                >
                  任务主题 / 背景
                </label>
                <textarea
                  id="team-create-topic"
                  value={topic}
                  onChange={(e) => setTopic(e.target.value)}
                  rows={3}
                  placeholder="描述团队要解决的任务或讨论的主题……"
                  className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)] resize-none"
                />
              </div>
              <div>
                <div className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5">
                  团队协作模式
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                  {TEAM_TYPES.map((t) => {
                    const active = teamType === t.type;
                    return (
                      <button
                        key={t.type}
                        onClick={() => setTeamType(t.type)}
                        className={`p-3 rounded-md border text-left transition-colors ${
                          active
                            ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                            : "border-[var(--color-border-default)] bg-[var(--color-bg-input)] hover:bg-[var(--color-accent-subtle)]"
                        }`}
                      >
                        <div className="flex items-center gap-2 mb-1">
                          <span style={{ color: t.color }}>{t.icon}</span>
                          <span className="text-sm font-semibold text-[var(--color-text-primary)]">
                            {t.label}
                          </span>
                        </div>
                        <p className="text-xs text-[var(--color-text-secondary)] leading-snug">
                          {t.desc}
                        </p>
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
          )}

          {/* ===== Step 2 成员选择 ===== */}
          {step === 1 && (
            <div className="space-y-4">
              <div className="flex items-center justify-between">
                <div className="text-xs text-[var(--color-text-secondary)]">
                  当前模式要求：{" "}
                  <span className="text-[var(--color-accent)] font-semibold">
                    {MODE_REQUIREMENTS[teamType]}
                  </span>
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  <select
                    value={generateCount}
                    onChange={(e) => setGenerateCount(parseInt(e.target.value, 10))}
                    aria-label="生成成员数量"
                    disabled={generating}
                    className="px-2 py-1.5 text-xs field-sm text-[var(--color-text-primary)] focus:outline-none disabled:opacity-50"
                  >
                    {[2, 3, 4, 5, 6, 7, 8].map((n) => (
                      <option key={n} value={n}>
                        {n} 人
                      </option>
                    ))}
                  </select>
                  <button
                    onClick={handleGenerate}
                    disabled={generating}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 text-xs font-semibold text-[var(--color-accent)] bg-[var(--color-accent-subtle)] border border-[var(--color-accent-muted)] hover:bg-[var(--color-accent-muted)] rounded-sm transition-colors disabled:opacity-50"
                  >
                    {generating ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <Wand2 size={14} />
                    )}
                    智能生成
                  </button>
                </div>
              </div>

              {/* 校验错误：仅在用户已操作（增删成员/生成/尝试下一步）后展示 */}
              {compositionTouched && validationError && (
                <div className="flex items-center gap-2 px-3 py-2 rounded-md bg-[var(--color-warning-subtle)] border border-[var(--color-warning-muted)] text-xs text-[var(--color-warning)]">
                  <AlertTriangle size={14} />
                  {validationError}
                </div>
              )}

              {/* 已选成员 */}
              <div className="space-y-2">
                {agentConfigs.length === 0 ? (
                  <div className="text-center py-6 text-xs text-[var(--color-text-tertiary)] dropzone">
                    尚未选择成员，可「智能生成」或从下方选择已有智能体
                  </div>
                ) : (
                  agentConfigs.map((c) => (
                    <div
                      key={c.agent_id}
                      className="flex items-center gap-3 p-2.5 field"
                    >
                      <div className="w-8 h-8 rounded-full bg-[var(--color-accent-subtle)] flex items-center justify-center text-xs font-semibold text-[var(--color-accent)] shrink-0">
                        {c.agent_name.slice(0, 1).toUpperCase()}
                      </div>
                      <div className="flex-1 min-w-0">
                        <input
                          value={c.agent_name}
                          onChange={(e) =>
                            updateConfig(c.agent_id, {
                              agent_name: e.target.value,
                            })
                          }
                          aria-label="成员名称"
                          className="w-full text-sm font-semibold text-[var(--color-text-primary)] bg-transparent focus:outline-none"
                        />
                        <input
                          value={c.background ?? ""}
                          onChange={(e) =>
                            updateConfig(c.agent_id, {
                              background: e.target.value,
                            })
                          }
                          placeholder="角色背景（可选）"
                          aria-label="成员角色背景"
                          className="w-full text-xs text-[var(--color-text-secondary)] bg-transparent focus:outline-none mt-0.5"
                        />
                      </div>
                      <select
                        value={c.agent_type}
                        onChange={(e) =>
                          updateConfig(c.agent_id, {
                            agent_type: e.target.value as AgentType,
                          })
                        }
                        aria-label="成员团队角色"
                        className="px-2 py-1 text-xs field-sm text-[var(--color-text-primary)] focus:outline-none"
                      >
                        {AGENT_TYPES.map((at) => (
                          <option key={at.type} value={at.type}>
                            {at.label}
                          </option>
                        ))}
                      </select>
                      <select
                        value={c.model ?? ""}
                        onChange={(e) =>
                          updateConfig(c.agent_id, {
                            model: e.target.value || undefined,
                          })
                        }
                        aria-label="成员模型"
                        /* eslint-disable-next-line ava-style/no-native-title -- 原生 select 表单控件的输入辅助提示，hover Tooltip 会遮挡下拉交互，保留原生 title */
                        title="成员级模型覆盖（跟随默认模型时留空）"
                        className="px-2 py-1 text-xs field-sm text-[var(--color-text-primary)] focus:outline-none max-w-32"
                      >
                        <option value="">跟随默认模型</option>
                        {chatModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.displayName}
                          </option>
                        ))}
                      </select>
                      <button
                        onClick={() => removeConfig(c.agent_id)}
                        aria-label="移除成员"
                        className="p-1 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)] rounded-sm transition-colors"
                      >
                        <X size={15} />
                      </button>
                    </div>
                  ))
                )}
              </div>

              {/* 选择已有智能体：搜索 + 按职能分组 */}
              <div>
                <label
                  htmlFor="team-create-agent-search"
                  className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                >
                  从智能体广场选择
                </label>
                <div className="relative mb-2">
                  <Search
                    size={14}
                    className="absolute left-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
                  />
                  <input
                    id="team-create-agent-search"
                    value={agentSearch}
                    onChange={(e) => setAgentSearch(e.target.value)}
                    placeholder="搜索智能体名称或职能…"
                    className="w-full pl-9 pr-3 py-1.5 text-xs field text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)] focus:outline-none focus:border-[var(--color-border-focus)]"
                  />
                </div>
                <div className="max-h-56 space-y-3 overflow-y-auto custom-scrollbar pr-0.5">
                  {agentGroups.length === 0 ? (
                    <div className="py-4 text-center text-xs text-[var(--color-text-tertiary)] dropzone">
                      {existingAgents.length === 0
                        ? "智能体广场暂无智能体"
                        : "无匹配智能体"}
                    </div>
                  ) : (
                    agentGroups.map(([role, list]) => (
                      <div key={role}>
                        <div className="mb-1.5 text-11 font-semibold text-[var(--color-text-tertiary)] tracking-wide">
                          {role}
                          <span className="ml-1 opacity-60">({list.length})</span>
                        </div>
                        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2">
                          {list.map((a) => {
                            const selected = agentConfigs.some(
                              (c) => c.agent_id === a.agent_type,
                            );
                            return (
                              <Tooltip
                                key={a.agent_type}
                                content={`选择后预填推荐角色：${
                                  AGENT_TYPES.find(
                                    (at) =>
                                      at.type === recommendAgentRole(a.agent_role),
                                  )?.label ?? "参与者"
                                }`}
                                variant="multiline"
                                wrapperClassName="block"
                              >
                                <button
                                  onClick={() =>
                                    selected
                                      ? removeConfig(a.agent_type)
                                      : addExisting(a)
                                  }
                                  disabled={generating}
                                  className={`flex items-center gap-2 p-2 rounded-md border text-left transition-colors disabled:opacity-50 ${
                                    selected
                                      ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                                      : "border-[var(--color-border-default)] bg-[var(--color-bg-input)] hover:bg-[var(--color-accent-subtle)]"
                                  }`}
                                >
                                  <span className="w-7 h-7 rounded-full bg-[var(--color-bg-hover)] flex items-center justify-center text-11 font-semibold text-[var(--color-text-secondary)] shrink-0">
                                    {a.agent_name.slice(0, 1).toUpperCase()}
                                  </span>
                                  <span className="flex-1 min-w-0">
                                    <span className="block text-xs font-semibold text-[var(--color-text-primary)] truncate">
                                      {a.agent_name}
                                    </span>
                                    <span className="block text-11 text-[var(--color-text-tertiary)] truncate">
                                      {a.agent_role || "通用智能体"}
                                    </span>
                                  </span>
                                  {selected && (
                                    <Check size={14} className="text-[var(--color-accent)] shrink-0" />
                                  )}
                                </button>
                              </Tooltip>
                            );
                          })}
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </div>
            </div>
          )}

          {/* ===== Step 3 策略确认 ===== */}
          {step === 2 && (
            <div className="space-y-4">
              {/* 团队预览 */}
              <div className="p-3 field">
                <div className="flex items-center gap-2 mb-2">
                  <span className="text-sm font-semibold text-[var(--color-text-primary)]">
                    {name.trim() || "未命名团队"}
                  </span>
                  <span className="text-11 px-1.5 py-0.5 rounded-full bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                    {TEAM_TYPES.find((t) => t.type === teamType)?.label}
                  </span>
                </div>
                <p className="text-xs text-[var(--color-text-secondary)] line-clamp-2 mb-2">
                  {topic.trim() || "（未填写任务主题）"}
                </p>
                <p className="text-11 text-[var(--color-text-tertiary)] mb-2">
                  工作目录：{" "}
                  {workdirMode === "workspace_root"
                    ? `直接工作空间 · ${(workspacePath || "当前工作区").replace(/[\\/]+$/, "")}`
                    : `独立团队目录 · ${(workspacePath || "当前工作区").replace(/[\\/]+$/, "")}/.teams/<团队ID>/`}
                </p>
                <div className="flex flex-wrap gap-1">
                  {agentConfigs.map((c) => (
                    <span
                      key={c.agent_id}
                      className="text-11 px-1.5 py-0.5 rounded-full bg-[var(--color-bg-hover)] text-[var(--color-text-secondary)]"
                    >
                      {c.agent_name}
                      <span className="text-[var(--color-text-tertiary)]">
                        {" "}
                        · {AGENT_TYPES.find((a) => a.type === c.agent_type)?.label}
                        {c.model ? ` · ${c.model}` : ""}
                      </span>
                    </span>
                  ))}
                </div>
              </div>

              {/* 协调模式 */}
              <div>
                <div className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5">
                  协调模式
                </div>
                <div className="grid grid-cols-2 gap-2">
                  {(
                    [
                      { value: "flat", label: "扁平协作", desc: "成员平级，按就绪自动并行/串行" },
                      { value: "leader_driven", label: "负责人调度", desc: "负责人规划分派审核" },
                    ] as { value: CoordinationMode; label: string; desc: string }[]
                  ).map((m) => (
                    <button
                      key={m.value}
                      onClick={() => setCoordinationMode(m.value)}
                      className={`p-3 rounded-md border text-left transition-colors ${
                        coordinationMode === m.value
                          ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                          : "border-[var(--color-border-default)] bg-[var(--color-bg-input)] hover:bg-[var(--color-accent-subtle)]"
                      }`}
                    >
                      <div className="text-sm font-semibold text-[var(--color-text-primary)]">
                        {m.label}
                      </div>
                      <div className="text-xs text-[var(--color-text-secondary)]">
                        {m.desc}
                      </div>
                    </button>
                  ))}
                </div>
              </div>

              {/* 最大轮数 */}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label
                    htmlFor="team-create-max-turns"
                    className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                  >
                    最大轮数
                  </label>
                  <input
                    id="team-create-max-turns"
                    type="number"
                    min={1}
                    step={1}
                    value={maxTurns}
                    onChange={(e) => {
                      // 轮数必须为正整数（无「无限」语义）：非法输入回退 1。
                      const next = parseInt(e.target.value, 10);
                      setMaxTurns(Number.isFinite(next) && next >= 1 ? next : 1);
                    }}
                    className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] focus:outline-none"
                  />
                </div>
              </div>

              {/* 负责人选择（leader_driven） */}
              {coordinationMode === "leader_driven" && (
                <div>
                  <label
                    htmlFor="team-create-leader"
                    className="block text-xs font-semibold text-[var(--color-text-secondary)] mb-1.5"
                  >
                    负责人
                  </label>
                  <select
                    id="team-create-leader"
                    value={leaderAgentId}
                    onChange={(e) => setLeaderAgentId(e.target.value)}
                    className="w-full px-3 py-2 text-sm field text-[var(--color-text-primary)] focus:outline-none"
                  >
                    <option value="">请选择负责人</option>
                    {agentConfigs.map((c) => (
                      <option key={c.agent_id} value={c.agent_id}>
                        {c.agent_name}
                      </option>
                    ))}
                  </select>
                </div>
              )}
            </div>
          )}
        </motion.div>
      </AnimatePresence>

      {/* 创建失败 inline error：常驻展示服务端原因，可关闭 */}
      {submitError && (
        <div className="flex items-start gap-2 px-3 py-2 mt-4 rounded-md bg-[var(--color-error-subtle)] border border-[var(--color-error-muted)] text-xs text-[var(--color-error)]">
          <AlertTriangle size={14} className="shrink-0 mt-0.5" />
          <div className="flex-1 min-w-0 leading-relaxed">
            <span className="font-semibold">创建失败：</span>
            {submitError}
          </div>
          <button
            type="button"
            onClick={() => setSubmitError(null)}
            aria-label="关闭错误提示"
            className="shrink-0 p-0.5 rounded-sm hover:bg-[var(--color-error-muted)] transition-colors"
          >
            <X size={13} />
          </button>
        </div>
      )}

      {/* 底部操作 */}
      <div className="flex items-center justify-between pt-4 mt-4 border-t border-[var(--color-border-subtle)]">
        <button
          onClick={step === 0 ? onClose : handleBack}
          disabled={submitting}
          className="inline-flex items-center gap-1.5 px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] border border-[var(--color-border-default)] rounded-sm transition-colors disabled:opacity-50"
        >
          {step === 0 ? (
            <>
              <X size={14} /> 取消
            </>
          ) : (
            <>
              <ChevronLeft size={14} /> 上一步
            </>
          )}
        </button>

        <div className="flex items-center gap-2">
          {step < 2 ? (
            <button
              onClick={handleNext}
              disabled={submitting || (step === 0 && !name.trim())}
              className="inline-flex items-center gap-1.5 px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
            >
              下一步 <ChevronRight size={14} />
            </button>
          ) : (
            <button
              onClick={handleSubmit}
              disabled={submitting || !!validationError || agentConfigs.length === 0}
              className="inline-flex items-center gap-1.5 px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
            >
              {submitting ? (
                <Loader2 size={14} className="animate-spin" />
              ) : (
                <Check size={14} />
              )}
              创建团队
            </button>
          )}
        </div>
      </div>
    </Modal>
  );
}
