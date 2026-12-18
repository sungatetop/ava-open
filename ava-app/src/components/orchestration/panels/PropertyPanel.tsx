// 编排节点属性面板：按节点类型渲染对应配置表单（对齐 Dify 节点配置语义）。
// config 变更经 onUpdate 回写画布节点 data，保存时随图整体提交。
//
// 结构（P1-2 文件规模治理后）：
//   - propertyPanelUi.tsx        共享字段容器 / 输入类名 / 取值助手
//   - PropertyPanelOutputs.tsx   变量与输出编辑器（Start / HITL / End / 声明式输出）
//   - PropertyPanelFlow.tsx      控制流编辑器（错误策略 / 条件 / 赋值 / 聚合 / 迭代 / 路由）
//   - PropertyPanelLastRun.tsx   「上次运行」页
// 本文件只保留面板外壳（头部 / Tab）与按节点类型的分发。

import { useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import type { Node } from "reactflow";
import type { AgentDef } from "../../../types/agent";
import { agentsApi } from "../../../api/agents";
import { ModelPicker } from "../../settings/model/ModelPicker";
import { mcpApi } from "../../../api/mcp";
import { skillsApi } from "../../../api/skills";
import type {
  DeclaredOutputDef,
  FlowNodeData,
  HumanField,
  NodeType,
  StartVariableDef,
} from "../../../types/orchestration";
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import { NODE_REGISTRY, CREATIVE_NODE_TYPES } from "../nodes/registry";
import { CreativeConfigFields } from "../nodes/CreativeInlineConfig";
import { ComfyInlineConfig } from "../nodes/ComfyInlineConfig";
import type { CreativeTaskType } from "../../../api/creative";
import { PromptEditor } from "./PromptEditor";
import { VariablePicker } from "./VariablePicker";
import { MultiSelectDropdown, type SelectOption } from "../../common/MultiSelectDropdown";
import { Tooltip } from "../../common/Tooltip";
import { TOOL_LABELS } from "../../../constants/toolNames";
import {
  AssignConfigEditor,
  AggregatorConfigEditor,
  ErrorHandlingEditor,
  IterationConfigEditor,
  RouterConfigEditor,
  SemanticRouterConfigEditor,
} from "./PropertyPanelFlow";
import { LastRunPanel } from "./PropertyPanelLastRun";
import {
  DeclaredOutputsEditor,
  EndOutputsEditor,
  HumanFieldsEditor,
  StartVariablesEditor,
} from "./PropertyPanelOutputs";
import { Field, inputCls, num, str, stringList } from "./propertyPanelUi";

/** 内置工具下拉选项（TOOL_LABELS 登记表 → value=工具名 / label=中文动作）。 */
const TOOL_OPTIONS: SelectOption[] = Object.entries(TOOL_LABELS).map(([value, label]) => ({
  value,
  label,
}));

interface PropertyPanelProps {
  node: Node;
  onClose: () => void;
  onUpdate: (id: string, patch: Partial<FlowNodeData>) => void;
  /** 全部画布节点（供变量选择器计算可用上游变量）。 */
  nodes: Node[];
  /** 变量面板跳转到产出节点（画布居中）。 */
  onJumpToNode?: (nodeId: string) => void;
}

export function PropertyPanel({ node, onClose, onUpdate, nodes, onJumpToNode }: PropertyPanelProps) {
  const data = node.data as FlowNodeData;
  const type = data.type as NodeType;
  const config = (data.config ?? {}) as Record<string, unknown>;
  const registry = NODE_REGISTRY[type] ?? NODE_REGISTRY.agent;
  const Icon = registry.icon;
  const [tab, setTab] = useState<"settings" | "lastrun">("settings");
  const graphProgress = useOrchestrationStore((s) => s.graphProgress);
  const sessionStatus = useOrchestrationStore((s) => s.currentSession?.status);
  const isRunning = graphProgress?.phase === "progress" || sessionStatus === "running";

  const [agents, setAgents] = useState<AgentDef[]>([]);
  const [mcpServers, setMcpServers] = useState<string[]>([]);
  const [skills, setSkills] = useState<string[]>([]);

  // 下拉/多选数据源按需加载（智能体/MCP/技能）；模型目录由 ModelPicker 自主 ensure。
  useEffect(() => {
    const needAgents = type === "agent";
    const needMcp = type === "agent";
    const needSkills = type === "agent";
    if (!needAgents && !needMcp && !needSkills) return;
    let cancelled = false;
    if (needAgents) {
      agentsApi
        .list()
        .then((list) => {
          if (!cancelled) setAgents(list ?? []);
        })
        .catch(() => undefined);
    }
    if (needMcp) {
      mcpApi
        .list()
        .then((res) => {
          if (cancelled) return;
          const names = (res.servers ?? [])
            .map((s) => s.name)
            .filter((n): n is string => typeof n === "string" && n.length > 0);
          setMcpServers(names);
        })
        .catch(() => undefined);
    }
    if (needSkills) {
      skillsApi
        .list()
        .then((res) => {
          if (cancelled) return;
          setSkills((res.skills ?? []).map((s) => s.name));
        })
        .catch(() => undefined);
    }
    return () => {
      cancelled = true;
    };
  }, [type]);

  const setConfig = (patch: Record<string, unknown>) => {
    onUpdate(node.id, { config: { ...config, ...patch } });
  };

  // 变量引用插入（对齐 Dify）：光标处插入 {{#节点.输出#}}，无焦点/选区时追加末尾。
  const promptTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const insertRefAtCursor = (ref: string) => {
    const cur = str(config, "prompt");
    const el = promptTextareaRef.current;
    if (!el) {
      setConfig({ prompt: `${cur}${cur ? " " : ""}${ref}` });
      return;
    }
    const start = el.selectionStart ?? cur.length;
    const end = el.selectionEnd ?? cur.length;
    setConfig({ prompt: cur.slice(0, start) + ref + cur.slice(end) });
    requestAnimationFrame(() => {
      el.focus();
      el.setSelectionRange(start + ref.length, start + ref.length);
    });
  };

  const setLabel = (label: string) => {
    onUpdate(node.id, { label });
  };

  return (
    <aside className="flex h-full w-72 shrink-0 flex-col border-l border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)]">
      {/* 头部 */}
      <div className="flex shrink-0 items-center gap-2 border-b border-[var(--color-border-subtle)] px-4 py-3">
        <div className="flex h-7 w-7 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
          <Icon size={14} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
            {registry.label}节点
          </div>
          <input
            value={data.label}
            onChange={(e) => setLabel(e.target.value)}
            className="w-full border-none bg-transparent text-13 font-semibold text-[var(--color-text-primary)] outline-none"
          />
        </div>
        <Tooltip content="关闭" side="top">
          <button
            onClick={onClose}
            aria-label="关闭"
            className="rounded p-1 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
          >
            <X size={15} />
          </button>
        </Tooltip>
      </div>

      {/* Tab 切换：设置 / 上次运行 */}
      <div className="flex shrink-0 border-b border-[var(--color-border-subtle)]">
        <button
          onClick={() => setTab("settings")}
          className={`flex-1 border-b-2 px-2 py-2 text-12 font-semibold transition-colors ${
            tab === "settings"
              ? "border-[var(--color-accent)] text-[var(--color-accent)]"
              : "border-transparent text-[var(--color-text-tertiary)] hover:text-[var(--color-text-secondary)]"
          }`}
        >
          设置
        </button>
        <button
          onClick={() => setTab("lastrun")}
          className={`flex-1 border-b-2 px-2 py-2 text-12 font-semibold transition-colors ${
            tab === "lastrun"
              ? "border-[var(--color-accent)] text-[var(--color-accent)]"
              : "border-transparent text-[var(--color-text-tertiary)] hover:text-[var(--color-text-secondary)]"
          }`}
        >
          上次运行
        </button>
      </div>

      {/* 配置区 / 上次运行结果 */}
      {tab === "lastrun" ? (
        <LastRunPanel nodeId={node.id} />
      ) : (
        <div className="flex-1 overflow-y-auto px-4 py-3">
          {type === "llm" && (
            <>
              <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
                单轮模型调用：Prompt 模板 + 变量引用，不绑定工具、不执行智能体循环。
              </p>
              <Field label="模型" hint="内嵌配置，无需单独选择器节点">
                <ModelPicker
                  value={str(config, "model_id")}
                  onChange={(v) => setConfig({ model_id: v || undefined })}
                  allowEmpty
                  buttonClassName={`${inputCls} flex items-center gap-2 text-left`}
                />
              </Field>
              <Field label="系统提示词" hint="可选；为本次调用注入 system 角色">
                <textarea
                  value={str(config, "system_prompt")}
                  onChange={(e) => setConfig({ system_prompt: e.target.value || undefined })}
                  rows={3}
                  placeholder="设定模型角色与约束…"
                  className={`${inputCls} resize-y`}
                />
              </Field>
              <Field label="提示词" hint="支持 {{#节点.输出#}} 引用上游变量">
                <PromptEditor
                  value={str(config, "prompt")}
                  onChange={(next) => setConfig({ prompt: next })}
                  rows={6}
                  placeholder="输入提示词模板…"
                  onRemoveRef={() => undefined}
                  textareaRef={promptTextareaRef}
                />
                <div className="mt-1.5">
                  <VariablePicker
                    currentNodeId={node.id}
                    nodes={nodes}
                    onInsert={insertRefAtCursor}
                    onJumpToNode={(id) => onJumpToNode?.(id)}
                  />
                </div>
              </Field>
              <DeclaredOutputsEditor
                value={config.declared_outputs as DeclaredOutputDef[] | undefined}
                onChange={(next) => setConfig({ declared_outputs: next })}
              />
            </>
          )}

          {type === "agent" && (
            <>
              <Field label="绑定智能体" hint="内嵌配置；旧图连线 agent_selector 时连线值优先">
                <select
                  value={str(config, "agent_id")}
                  onChange={(e) => setConfig({ agent_id: e.target.value || undefined })}
                  className={inputCls}
                >
                  <option value="">不绑定（仅提示词）</option>
                  {agents.map((a) => (
                    <option key={a.agent_type} value={a.agent_type}>
                      {a.agent_name}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="模型" hint="内嵌配置；上游连线到 model_id 端口时连线值优先">
                <ModelPicker
                  value={str(config, "model_id")}
                  onChange={(v) => setConfig({ model_id: v || undefined })}
                  allowEmpty
                  buttonClassName={`${inputCls} flex items-center gap-2 text-left`}
                />
              </Field>
              <Field label="系统提示词" hint="可选；为本次调用注入 system 角色">
                <textarea
                  value={str(config, "system_prompt")}
                  onChange={(e) => setConfig({ system_prompt: e.target.value || undefined })}
                  rows={3}
                  placeholder="设定智能体角色与约束…"
                  className={`${inputCls} resize-y`}
                />
              </Field>
              <Field label="提示词" hint="支持 {{节点.输出}} 引用上游变量">
                <PromptEditor
                  value={str(config, "prompt")}
                  onChange={(next) => setConfig({ prompt: next })}
                  rows={6}
                  placeholder="输入系统提示词…"
                  onRemoveRef={() => undefined}
                  textareaRef={promptTextareaRef}
                />
                <div className="mt-1.5">
                  <VariablePicker
                    currentNodeId={node.id}
                    nodes={nodes}
                    onInsert={insertRefAtCursor}
                    onJumpToNode={(id) => onJumpToNode?.(id)}
                  />
                </div>
              </Field>
              <Field label="温度 (temperature)" hint="上游连线到 params 端口时连线值优先">
                <input
                  type="number"
                  step="0.1"
                  min="0"
                  max="2"
                  value={num(config, "temperature", 0.7)}
                  onChange={(e) => setConfig({ temperature: Number(e.target.value) })}
                  className={inputCls}
                />
              </Field>
              <Field label="最大 Token 数" hint="上游连线到 params 端口时连线值优先">
                <input
                  type="number"
                  value={num(config, "max_tokens", 4096)}
                  onChange={(e) => setConfig({ max_tokens: Number(e.target.value) })}
                  className={inputCls}
                />
              </Field>
              <Field
                label="工具白名单"
                hint="留空 = 默认面（全部内置工具减编排域高危工具）；上游连线到 tools 端口时连线值优先"
              >
                <MultiSelectDropdown
                  values={stringList(config.tools)}
                  options={TOOL_OPTIONS}
                  placeholder="留空 = 默认工具面"
                  disabled={isRunning}
                  onChange={(next) => setConfig({ tools: next })}
                  emptyText="无内置工具"
                />
              </Field>
              <Field label="MCP 服务" hint="留空 = 不加载 MCP；上游连线到 mcp_servers 端口时连线值优先">
                <MultiSelectDropdown
                  values={stringList(config.mcp_servers)}
                  options={mcpServers.map((s) => ({ value: s }))}
                  placeholder="留空 = 不加载 MCP"
                  disabled={isRunning}
                  onChange={(next) => setConfig({ mcp_servers: next })}
                  emptyText="尚未配置 MCP 服务"
                />
              </Field>
              <Field label="技能" hint="留空 = 不挂载技能；上游连线到 skills 端口时连线值优先">
                <MultiSelectDropdown
                  values={stringList(config.skills)}
                  options={skills.map((s) => ({ value: s }))}
                  placeholder="留空 = 不挂载技能"
                  disabled={isRunning}
                  onChange={(next) => setConfig({ skills: next })}
                  emptyText="尚未安装技能"
                />
              </Field>
              <DeclaredOutputsEditor
                value={config.declared_outputs as DeclaredOutputDef[] | undefined}
                onChange={(next) => setConfig({ declared_outputs: next })}
              />
            </>
          )}

          {type === "start" && (
            <>
              <StartVariablesEditor
                value={config.variables as StartVariableDef[] | undefined}
                onChange={(next) => setConfig({ variables: next })}
              />
              {!(config.variables as StartVariableDef[] | undefined)?.length && (
                <Field label="初始输入内容" hint="留空时执行默认值 Flow started">
                  <textarea
                    value={str(config, "content")}
                    onChange={(e) => setConfig({ content: e.target.value })}
                    rows={4}
                    className={`${inputCls} resize-y`}
                  />
                </Field>
              )}
            </>
          )}

          {type === "text_assign" && (
            <Field label="文本内容" hint="作为 content 输出注入下游">
              <textarea
                value={str(config, "content")}
                onChange={(e) => setConfig({ content: e.target.value })}
                rows={4}
                className={`${inputCls} resize-y`}
              />
            </Field>
          )}

          {type === "assign" && (
            <AssignConfigEditor
              config={config}
              setConfig={setConfig}
              nodes={nodes}
              currentNodeId={node.id}
              onJumpToNode={(id) => onJumpToNode?.(id)}
            />
          )}

          {type === "knowledge_base" && (
            <Field label="知识库 ID">
              <input
                value={str(config, "kb_id")}
                onChange={(e) => setConfig({ kb_id: e.target.value })}
                className={inputCls}
              />
            </Field>
          )}

          {(type === "file" || type === "image") && (
            <Field label="文件路径" hint="相对于编排工作空间">
              <input
                value={str(config, "file_path")}
                onChange={(e) => setConfig({ file_path: e.target.value })}
                className={inputCls}
              />
            </Field>
          )}

          {type === "loop" && (
            <>
              <Field label="通过条件" hint="LLM 判定 next（通过）/ back（打回）的条件描述">
                <textarea
                  value={str(config, "condition")}
                  onChange={(e) => setConfig({ condition: e.target.value })}
                  rows={3}
                  className={`${inputCls} resize-y`}
                />
              </Field>
              <Field label="最大迭代次数" hint="达到上限强制 next 通过">
                <input
                  type="number"
                  min="1"
                  max="10"
                  value={num(config, "max_retries", 3)}
                  onChange={(e) => setConfig({ max_retries: Number(e.target.value) })}
                  className={inputCls}
                />
              </Field>
            </>
          )}

          {type === "http" && (
            <>
              <Field label="URL" hint="支持 {{input.field}} 模板变量">
                <input
                  value={str(config, "url")}
                  onChange={(e) => setConfig({ url: e.target.value })}
                  placeholder="https://api.example.com/…"
                  className={inputCls}
                />
              </Field>
              <Field label="HTTP 方法">
                <select
                  value={str(config, "method") || "GET"}
                  onChange={(e) => setConfig({ method: e.target.value })}
                  className={inputCls}
                >
                  {["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD"].map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="请求头（JSON）">
                <textarea
                  value={str(config, "headers")}
                  onChange={(e) => setConfig({ headers: e.target.value })}
                  rows={3}
                  placeholder='{"Authorization": "Bearer …"}'
                  className={`${inputCls} resize-y font-mono`}
                />
              </Field>
              <Field label="请求体（JSON）">
                <textarea
                  value={str(config, "body")}
                  onChange={(e) => setConfig({ body: e.target.value })}
                  rows={3}
                  placeholder='{"key": "value"}'
                  className={`${inputCls} resize-y font-mono`}
                />
              </Field>
              <Field label="超时（毫秒）">
                <input
                  type="number"
                  value={num(config, "timeout_ms", 30000)}
                  onChange={(e) => setConfig({ timeout_ms: Number(e.target.value) })}
                  className={inputCls}
                />
              </Field>
            </>
          )}

          {type === "error" && (
            <Field label="错误消息" hint="执行到此节点时主动抛错，触发 on_error 分支">
              <textarea
                value={str(config, "message")}
                onChange={(e) => setConfig({ message: e.target.value })}
                rows={3}
                className={`${inputCls} resize-y`}
              />
            </Field>
          )}

          {type === "router" && (
            <RouterConfigEditor
              config={config}
              setConfig={setConfig}
              nodes={nodes}
              currentNodeId={node.id}
              onJumpToNode={(id) => onJumpToNode?.(id)}
            />
          )}

          {type === "semantic_router" && <SemanticRouterConfigEditor config={config} setConfig={setConfig} />}

          {(type === "agent" || type === "llm" || type === "http") && (
            <ErrorHandlingEditor config={config} setConfig={setConfig} />
          )}

          {type === "end" && (
            <EndOutputsEditor
              config={config}
              setConfig={setConfig}
              nodes={nodes}
              currentNodeId={node.id}
              onJumpToNode={(id) => onJumpToNode?.(id)}
            />
          )}

          {type === "join" && (
            <Field
              label="汇聚策略"
              hint="wait_all：等全部直连上游完成后执行一次；wait_any：任一直连上游完成即激活，迟到分支被吸收不再触发"
            >
              <select
                value={str(config, "strategy") || "wait_all"}
                onChange={(e) => setConfig({ strategy: e.target.value })}
                className={inputCls}
              >
                <option value="wait_all">等待全部上游（wait_all）</option>
                <option value="wait_any">任一上游完成（wait_any）</option>
              </select>
            </Field>
          )}

          {type === "aggregator" && (
            <AggregatorConfigEditor
              config={config}
              setConfig={setConfig}
              nodes={nodes}
              currentNodeId={node.id}
              onJumpToNode={(id) => onJumpToNode?.(id)}
            />
          )}

          {type === "iteration" && (
            <IterationConfigEditor
              config={config}
              setConfig={setConfig}
              nodes={nodes}
              currentNodeId={node.id}
              onJumpToNode={(id) => onJumpToNode?.(id)}
            />
          )}

          {type === "human_input" && (
            <>
              <Field label="提示文本" hint="暂停时展示给用户；支持 {{#节点.变量#}} 模板引用上游输出">
                <textarea
                  value={str(config, "prompt")}
                  onChange={(e) => setConfig({ prompt: e.target.value })}
                  placeholder="请填写以下信息后继续"
                  rows={3}
                  className={`${inputCls} resize-y`}
                />
              </Field>
              <HumanFieldsEditor
                value={Array.isArray(config.fields) ? (config.fields as HumanField[]) : []}
                onChange={(next) => setConfig({ fields: next ?? [] })}
              />
              <p className="text-11 text-[var(--color-text-tertiary)]">
                运行到此处将暂停等待用户提交表单，提交后从下游增量续跑。
              </p>
            </>
          )}

          {CREATIVE_NODE_TYPES.has(type) && (
            <CreativeConfigFields
              taskType={type as CreativeTaskType}
              config={config}
              disabled={isRunning}
              onChange={setConfig}
            />
          )}

          {type === "comfy_workflow" && (
            <ComfyInlineConfig config={config} disabled={isRunning} onChange={setConfig} />
          )}

          {type === "text_input" && (
            <p className="py-4 text-center text-11 text-[var(--color-text-tertiary)]">此节点无需配置。</p>
          )}
        </div>
      )}
    </aside>
  );
}
