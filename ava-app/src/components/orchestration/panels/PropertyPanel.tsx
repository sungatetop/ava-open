// 编排节点属性面板：选中节点的配置编辑（按节点类型渲染字段）。
// config 变更经 onUpdate 回写画布节点 data，保存时随图整体提交。

import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronUp, Info, X } from "lucide-react";
import type { Node } from "reactflow";
import type { AgentDef } from "../../../types/agent";
import { agentsApi } from "../../../api/agents";
import { ModelPicker } from "../../settings/model/ModelPicker";
import { mcpApi } from "../../../api/mcp";
import { skillsApi } from "../../../api/skills";
import type {
  CondOp,
  DeclaredOutputDef,
  EndOutputDef,
  FlowNodeData,
  GroupLogic,
  HumanField,
  HumanFieldType,
  IterationErrorMode,
  NodeType,
  OutputFailureAction,
  OutputVarType,
  RouterBranch,
  RouterCond,
  RouterGroup,
  StartVariableDef,
  StartVarType,
} from "../../../types/orchestration";
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import { fmtDuration } from "../../../utils/duration";
import { NODE_REGISTRY, CREATIVE_NODE_TYPES } from "../nodes/registry";
import { CreativeConfigFields } from "../nodes/CreativeInlineConfig";
import { ComfyInlineConfig } from "../nodes/ComfyInlineConfig";
import type { CreativeTaskType } from "../../../api/creative";
import { PromptEditor } from "./PromptEditor";
import { VariablePicker } from "./VariablePicker";
import { MultiSelectDropdown, type SelectOption } from "../../common/MultiSelectDropdown";
import { Tooltip } from "../../common/Tooltip";
import { TOOL_LABELS } from "../../../constants/toolNames";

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

/** 表单字段容器（hint 以 tooltip 形式挂在 label 的信息图标上）。 */
function Field({ label, children, hint }: { label: string; children: React.ReactNode; hint?: string }) {
  return (
    <div className="mb-3">
      <label className="mb-1 flex items-center gap-1 text-11 font-semibold text-[var(--color-text-secondary)]">
        {label}
        {hint && (
          <Tooltip content={hint} variant="multiline">
            <span className="flex cursor-help">
              <Info size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
            </span>
          </Tooltip>
        )}
      </label>
      {children}
    </div>
  );
}

const inputCls =
  "w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

/** Start 输入变量行编辑（对齐 Dify Start 节点 variables：名称/类型/必填）。
 *  text 变量经 `{{#节点.变量名#}}` 模板引用；image 变量传本地路径，运行时
 *  系统级注入多模态输入（sys.files 语义）。全部删除即回到旧 content 语义。 */
function StartVariablesEditor({
  value,
  onChange,
}: {
  value?: StartVariableDef[];
  onChange: (next: StartVariableDef[] | undefined) => void;
}) {
  const vars = value ?? [];
  const update = (i: number, patch: Partial<StartVariableDef>) => {
    onChange(vars.map((v, idx) => (idx === i ? { ...v, ...patch } : v)));
  };
  return (
    <Field
      label="输入变量"
      hint="text 经 {{#节点.变量名#}} 模板引用；image 传本地路径并系统级注入多模态输入"
    >
      <div className="space-y-1.5">
        {vars.map((v, i) => (
          <div key={i} className="flex items-center gap-1.5">
            <input
              value={v.name}
              onChange={(e) => update(i, { name: e.target.value })}
              placeholder="变量名"
              className={`${inputCls} min-w-0 flex-1 py-1`}
            />
            <select
              value={v.var_type}
              onChange={(e) => update(i, { var_type: e.target.value as StartVarType })}
              className={`${inputCls} w-16 shrink-0 px-1 py-1`}
            >
              <option value="text">文本</option>
              <option value="image">图像</option>
            </select>
            <Tooltip content="运行时缺失即 Start 节点失败" wrapperClassName="inline-flex shrink-0">
              <label className="flex cursor-pointer items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
                <input
                  type="checkbox"
                  checked={!!v.required}
                  onChange={(e) => update(i, { required: e.target.checked })}
                  className="accent-[var(--color-accent)]"
                />
                必填
              </label>
            </Tooltip>
            <Tooltip content="删除变量" side="top">
              <button
                type="button"
                onClick={() => onChange(vars.length > 1 ? vars.filter((_, idx) => idx !== i) : undefined)}
                aria-label="删除变量"
                className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <X size={12} />
              </button>
            </Tooltip>
          </div>
        ))}
        <button
          type="button"
          onClick={() => onChange([...vars, { name: `var_${vars.length + 1}`, label: "", var_type: "text" }])}
          className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          + 添加变量
        </button>
      </div>
    </Field>
  );
}

/** 声明输出名合法性（对齐后端 ^[A-Za-z_][A-Za-z0-9_]*$）。 */
function isValidOutputName(name: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(name);
}

/** HITL 表单字段行编辑（对齐 Dify human_input variables：键/显示名/类型/必填）。
 *  select 类型展开候选值编辑（每行一个）；提交 values 以 key 为键，节点输出
 *  `{fields: values}` 后经 `{{#节点.fields.键#}}` 模板引用。 */
function HumanFieldsEditor({
  value,
  onChange,
}: {
  value?: HumanField[];
  onChange: (next: HumanField[] | undefined) => void;
}) {
  const fields = value ?? [];
  const update = (i: number, patch: Partial<HumanField>) => {
    onChange(fields.map((f, idx) => (idx === i ? { ...f, ...patch } : f)));
  };
  return (
    <Field
      label="表单字段"
      hint="用户提交后节点输出 {fields: 值}；下游经 {{#节点.fields.键#}} 引用（select 候选值每行一个）"
    >
      <div className="space-y-1.5">
        {fields.map((f, i) => (
          <div
            key={i}
            className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5"
          >
            <div className="flex items-center gap-1.5">
              <input
                value={f.key}
                onChange={(e) => update(i, { key: e.target.value })}
                placeholder="键 (英文)"
                className={`${inputCls} min-w-0 flex-1 py-1`}
              />
              <input
                value={f.label}
                onChange={(e) => update(i, { label: e.target.value })}
                placeholder="显示名"
                className={`${inputCls} min-w-0 flex-1 py-1`}
              />
              <select
                value={f.field_type}
                onChange={(e) => update(i, { field_type: e.target.value as HumanFieldType })}
                className={`${inputCls} w-16 shrink-0 px-1 py-1`}
              >
                <option value="paragraph">文本</option>
                <option value="select">单选</option>
              </select>
              <Tooltip content="提交时校验必填" wrapperClassName="inline-flex shrink-0">
                <label className="flex cursor-pointer items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
                  <input
                    type="checkbox"
                    checked={!!f.required}
                    onChange={(e) => update(i, { required: e.target.checked })}
                    className="accent-[var(--color-accent)]"
                  />
                  必填
                </label>
              </Tooltip>
              <Tooltip content="删除字段" side="top">
                <button
                  type="button"
                  onClick={() =>
                    onChange(fields.length > 1 ? fields.filter((_, idx) => idx !== i) : undefined)
                  }
                  aria-label="删除字段"
                  className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                >
                  <X size={12} />
                </button>
              </Tooltip>
            </div>
            {f.field_type === "select" && (
              <textarea
                value={(f.options ?? []).join("\n")}
                onChange={(e) =>
                  update(i, {
                    options: e.target.value
                      .split("\n")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  })
                }
                placeholder={"候选值（每行一个）\n选项 A\n选项 B"}
                rows={3}
                className={`${inputCls} resize-y py-1`}
              />
            )}
          </div>
        ))}
        <button
          type="button"
          onClick={() =>
            onChange([
              ...fields,
              {
                key: `field_${fields.length + 1}`,
                label: "",
                field_type: "paragraph",
                required: false,
              },
            ])
          }
          className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          + 添加字段
        </button>
      </div>
    </Field>
  );
}

/** End 输出变量编辑器（对齐 Dify End 节点 outputs：变量名 + 上游变量引用）。
 *  声明后 run 终态输出 {变量名: 上游值}，经运行详情/OrchestrationRun 暴露。 */
function EndOutputsEditor({
  config,
  setConfig,
  nodes,
  currentNodeId,
  onJumpToNode,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
}) {
  const outputs = (Array.isArray(config.outputs) ? config.outputs : []) as EndOutputDef[];
  const update = (next: EndOutputDef[]) => setConfig({ outputs: next });
  const patch = (i: number, p: Partial<EndOutputDef>) =>
    update(outputs.map((o, idx) => (idx === i ? { ...o, ...p } : o)));
  const selectorText = (sel: string[]): string => sel.join(".");

  return (
    <Field
      label="输出变量"
      hint="声明后 run 终态输出 {变量名: 上游值}；未声明时自动从连线上游节点输出派生"
    >
      <div className="space-y-1.5">
        {outputs.map((o, i) => (
          <div
            key={i}
            className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5"
          >
            <div className="flex items-center gap-1.5">
              <input
                value={o.name}
                onChange={(e) => patch(i, { name: e.target.value })}
                placeholder="变量名（如 answer）"
                className={`${inputCls} min-w-0 flex-1 py-1 ${
                  o.name && !isValidOutputName(o.name)
                    ? "border-[var(--color-error)]/60 focus:border-[var(--color-error)]"
                    : ""
                }`}
              />
              <Tooltip content="删除输出变量" side="top">
                <button
                  type="button"
                  onClick={() => update(outputs.filter((_, idx) => idx !== i))}
                  aria-label="删除输出变量"
                  className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                >
                  <X size={12} />
                </button>
              </Tooltip>
            </div>
            <div className="flex items-center gap-1.5">
              <input
                value={selectorText(o.value_selector ?? [])}
                onChange={(e) =>
                  patch(i, {
                    value_selector: e.target.value
                      .split(".")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  })
                }
                placeholder="上游变量路径（node.var）"
                className={`${inputCls} min-w-0 flex-1 py-1`}
              />
              <div className="w-24 shrink-0">
                <VariablePicker
                  currentNodeId={currentNodeId}
                  nodes={nodes}
                  onInsert={(ref) =>
                    patch(i, {
                      value_selector: ref
                        .replace(/^\{\{#/, "")
                        .replace(/#\}$/, "")
                        .split(".")
                        .filter(Boolean),
                    })
                  }
                  onJumpToNode={onJumpToNode}
                />
              </div>
            </div>
          </div>
        ))}
        <button
          type="button"
          onClick={() =>
            update([...outputs, { name: `output_${outputs.length + 1}`, value_selector: [] }])
          }
          className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          + 添加输出变量
        </button>
      </div>
    </Field>
  );
}

const OUTPUT_TYPE_OPTIONS: Array<{ value: OutputVarType; label: string }> = [
  { value: "string", label: "字符串" },
  { value: "number", label: "数字" },
  { value: "boolean", label: "布尔" },
  { value: "object", label: "对象" },
  { value: "array", label: "数组" },
];

const FAILURE_ACTION_OPTIONS: Array<{ value: OutputFailureAction; label: string }> = [
  { value: "stop", label: "中断流程" },
  { value: "use_default", label: "使用默认值" },
  { value: "fail_branch", label: "走失败分支" },
];

/** 声明式结构化输出编辑器（对齐 Dify DeclaredOutputConfig；LLM/Agent 共用）。
 *  非空声明使节点输出增 `structured` 字段：LLM 走 prompt JSON 指令 + 解析校验，
 *  Agent 走合成工具 SubmitOutput 提交；下游经 {{#节点.structured.字段#}} 引用。 */
function DeclaredOutputsEditor({
  value,
  onChange,
}: {
  value?: DeclaredOutputDef[];
  onChange: (next: DeclaredOutputDef[] | undefined) => void;
}) {
  const decls = value ?? [];
  const update = (i: number, patch: Partial<DeclaredOutputDef>) => {
    onChange(decls.map((d, idx) => (idx === i ? { ...d, ...patch } : d)));
  };
  const updateFailure = (
    i: number,
    patch: Partial<NonNullable<DeclaredOutputDef["failure"]>>,
  ) => {
    const d = decls[i];
    update(i, { failure: { ...d.failure, ...patch } });
  };
  const defaultValueText = (v: unknown): string => {
    if (v === undefined || v === null) return "";
    return typeof v === "string" ? v : JSON.stringify(v);
  };
  const parseDefaultValue = (text: string): unknown => {
    const t = text.trim();
    if (t === "") return "";
    try {
      return JSON.parse(t);
    } catch {
      return text;
    }
  };
  const invalidNames = decls.filter((d) => !isValidOutputName(d.name));

  return (
    <Field
      label="输出声明"
      hint="声明后节点输出含 structured 字段：名称经 {{#节点.structured.名称#}} 引用；Agent 节点经 SubmitOutput 工具提交，LLM 节点要求返回 JSON"
    >
      <div className="space-y-2">
        {decls.map((d, i) => {
          const failure = d.failure ?? {};
          const retry = failure.retry ?? {};
          const action = failure.on_failure ?? "stop";
          return (
            <div key={i} className="rounded-md border border-[var(--color-border-subtle)] p-2.5">
              <div className="mb-1.5 flex items-center justify-between">
                <span className="text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
                  输出 {i + 1}
                </span>
                <Tooltip content="删除声明" side="top">
                  <button
                    type="button"
                    onClick={() =>
                      onChange(decls.length > 1 ? decls.filter((_, idx) => idx !== i) : undefined)
                    }
                    aria-label="删除声明"
                    className="rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  >
                    <X size={12} />
                  </button>
                </Tooltip>
              </div>
              <div className="mb-1.5 flex items-center gap-1.5">
                <input
                  value={d.name}
                  onChange={(e) => update(i, { name: e.target.value })}
                  placeholder="输出名（英文标识）"
                  className={`${inputCls} min-w-0 flex-1 py-1 ${
                    !isValidOutputName(d.name) ? "border-[var(--color-error)]/60" : ""
                  }`}
                />
                <select
                  value={d.type}
                  onChange={(e) => update(i, { type: e.target.value as OutputVarType })}
                  className={`${inputCls} w-20 shrink-0 px-1 py-1`}
                >
                  {OUTPUT_TYPE_OPTIONS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
                <Tooltip content="缺失/类型不符时按失败策略处理" wrapperClassName="inline-flex shrink-0">
                  <label className="flex cursor-pointer items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
                    <input
                      type="checkbox"
                      checked={d.required !== false}
                      onChange={(e) => update(i, { required: e.target.checked })}
                      className="accent-[var(--color-accent)]"
                    />
                    必填
                  </label>
                </Tooltip>
              </div>
              {d.name.length > 0 && !isValidOutputName(d.name) && (
                <p className="mb-1.5 text-11 text-[var(--color-error)]">
                  名称须以字母或下划线开头，仅含字母/数字/下划线
                </p>
              )}
              <input
                value={d.description ?? ""}
                onChange={(e) =>
                  update(i, { description: e.target.value || undefined })
                }
                placeholder="输出说明（指导模型生成内容）"
                className={`${inputCls} mb-1.5 py-1`}
              />
              <div className="flex items-center gap-1.5">
                <label className="flex shrink-0 cursor-pointer items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
                  <input
                    type="checkbox"
                    checked={!!retry.enabled}
                    onChange={(e) =>
                      updateFailure(i, {
                        retry: e.target.checked
                          ? { enabled: true, max_retries: retry.max_retries ?? 1 }
                          : undefined,
                      })
                    }
                    className="accent-[var(--color-accent)]"
                  />
                  失败重试
                </label>
                {retry.enabled && (
                  <Tooltip content="最大重试次数（≤10）" wrapperClassName="inline-flex shrink-0">
                    <input
                      type="number"
                      min="1"
                      max="10"
                      value={retry.max_retries ?? 1}
                      onChange={(e) =>
                        updateFailure(i, {
                          retry: { enabled: true, max_retries: Number(e.target.value) },
                        })
                      }
                      className={`${inputCls} w-16 px-1 py-1`}
                    />
                  </Tooltip>
                )}
                <Tooltip content="重试耗尽仍失败时的处理" wrapperClassName="inline-flex min-w-0 flex-1">
                  <select
                    value={action}
                    onChange={(e) => {
                      const next = e.target.value as OutputFailureAction;
                      updateFailure(i, {
                        on_failure: next,
                        default_value:
                          next === "use_default" && failure.default_value === undefined
                            ? ""
                            : next === "use_default"
                              ? failure.default_value
                              : undefined,
                      });
                    }}
                    className={`${inputCls} min-w-0 flex-1 px-1 py-1`}
                  >
                    {FAILURE_ACTION_OPTIONS.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </Tooltip>
              </div>
              {action === "use_default" && (
                <input
                  value={defaultValueText(failure.default_value)}
                  onChange={(e) => updateFailure(i, { default_value: parseDefaultValue(e.target.value) })}
                  placeholder="默认值（JSON 或文本）"
                  className={`${inputCls} mt-1.5 py-1`}
                />
              )}
            </div>
          );
        })}
        <button
          type="button"
          onClick={() =>
            onChange([...decls, { name: "", type: "string", required: true }])
          }
          className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          + 添加输出声明
        </button>
        {invalidNames.length > 0 && (
          <p className="text-11 text-[var(--color-text-tertiary)]">
            保存时将校验输出名合法性（非法名会被拒绝）
          </p>
        )}
      </div>
    </Field>
  );
}

/** 读取 config 中 string[] 字段为字符串数组（非数组返回空数组）。 */
function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((v): v is string => typeof v === "string");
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
    const cur = str("prompt");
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

  const str = (key: string): string => {
    const v = config[key];
    return typeof v === "string" ? v : "";
  };
  const num = (key: string, def: number): number => {
    const v = config[key];
    return typeof v === "number" ? v : def;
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
                value={str("model_id")}
                onChange={(v) => setConfig({ model_id: v || undefined })}
                allowEmpty
                buttonClassName={`${inputCls} flex items-center gap-2 text-left`}
              />
            </Field>
            <Field label="系统提示词" hint="可选；为本次调用注入 system 角色">
              <textarea
                value={str("system_prompt")}
                onChange={(e) => setConfig({ system_prompt: e.target.value || undefined })}
                rows={3}
                placeholder="设定模型角色与约束…"
                className={`${inputCls} resize-y`}
              />
            </Field>
            <Field label="提示词" hint="支持 {{#节点.输出#}} 引用上游变量">
              <PromptEditor
                value={str("prompt")}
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
            <Field label="温度 (temperature)">
              <input
                type="number"
                step="0.1"
                min="0"
                max="2"
                value={num("temperature", 0.7)}
                onChange={(e) => setConfig({ temperature: Number(e.target.value) })}
                className={inputCls}
              />
            </Field>
            <Field label="最大 Token 数">
              <input
                type="number"
                value={num("max_tokens", 4096)}
                onChange={(e) => setConfig({ max_tokens: Number(e.target.value) })}
                className={inputCls}
              />
            </Field>
            <DeclaredOutputsEditor
              value={config.output_schema as DeclaredOutputDef[] | undefined}
              onChange={(next) => setConfig({ output_schema: next })}
            />
          </>
        )}

        {type === "agent" && (
          <>
            <Field label="绑定智能体" hint="内嵌配置；旧图连线 agent_selector 时连线值优先">
              <select
                value={str("agent_id")}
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
                value={str("model_id")}
                onChange={(v) => setConfig({ model_id: v || undefined })}
                allowEmpty
                buttonClassName={`${inputCls} flex items-center gap-2 text-left`}
              />
            </Field>
            <Field label="系统提示词" hint="可选；为本次调用注入 system 角色">
              <textarea
                value={str("system_prompt")}
                onChange={(e) => setConfig({ system_prompt: e.target.value || undefined })}
                rows={3}
                placeholder="设定智能体角色与约束…"
                className={`${inputCls} resize-y`}
              />
            </Field>
            <Field label="提示词" hint="支持 {{节点.输出}} 引用上游变量">
              <PromptEditor
                value={str("prompt")}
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
                value={num("temperature", 0.7)}
                onChange={(e) => setConfig({ temperature: Number(e.target.value) })}
                className={inputCls}
              />
            </Field>
            <Field label="最大 Token 数" hint="上游连线到 params 端口时连线值优先">
              <input
                type="number"
                value={num("max_tokens", 4096)}
                onChange={(e) => setConfig({ max_tokens: Number(e.target.value) })}
                className={inputCls}
              />
            </Field>
            <Field label="工具白名单" hint="留空 = 默认面（全部内置工具减编排域高危工具）；上游连线到 tools 端口时连线值优先">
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
                  value={str("content")}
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
              value={str("content")}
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
              value={str("kb_id")}
              onChange={(e) => setConfig({ kb_id: e.target.value })}
              className={inputCls}
            />
          </Field>
        )}

        {(type === "file" || type === "image") && (
          <Field label="文件路径" hint="相对于编排工作空间">
            <input
              value={str("file_path")}
              onChange={(e) => setConfig({ file_path: e.target.value })}
              className={inputCls}
            />
          </Field>
        )}

        {type === "loop" && (
          <>
            <Field label="通过条件" hint="LLM 判定 next（通过）/ back（打回）的条件描述">
              <textarea
                value={str("condition")}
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
                value={num("max_retries", 3)}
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
                value={str("url")}
                onChange={(e) => setConfig({ url: e.target.value })}
                placeholder="https://api.example.com/…"
                className={inputCls}
              />
            </Field>
            <Field label="HTTP 方法">
              <select
                value={str("method") || "GET"}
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
                value={str("headers")}
                onChange={(e) => setConfig({ headers: e.target.value })}
                rows={3}
                placeholder='{"Authorization": "Bearer …"}'
                className={`${inputCls} resize-y font-mono`}
              />
            </Field>
            <Field label="请求体（JSON）">
              <textarea
                value={str("body")}
                onChange={(e) => setConfig({ body: e.target.value })}
                rows={3}
                placeholder='{"key": "value"}'
                className={`${inputCls} resize-y font-mono`}
              />
            </Field>
            <Field label="超时（毫秒）">
              <input
                type="number"
                value={num("timeout_ms", 30000)}
                onChange={(e) => setConfig({ timeout_ms: Number(e.target.value) })}
                className={inputCls}
              />
            </Field>
          </>
        )}

        {type === "error" && (
          <Field label="错误消息" hint="执行到此节点时主动抛错，触发 on_error 分支">
            <textarea
              value={str("message")}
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

        {type === "semantic_router" && (
          <SemanticRouterConfigEditor config={config} setConfig={setConfig} />
        )}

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
              value={str("strategy") || "wait_all"}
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
                value={str("prompt")}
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
          <p className="py-4 text-center text-11 text-[var(--color-text-tertiary)]">
            此节点无需配置。
          </p>
        )}
      </div>
      )}
    </aside>
  );
}

// ---------------------------------------------------------------------------
// LastRun：展示该节点最近一次运行的输入/输出/耗时/tokens（读 runState）。
// ---------------------------------------------------------------------------

function LastRunPanel({ nodeId }: { nodeId: string }) {
  const runState = useOrchestrationStore((s) => s.runState);
  const output = runState?.node_outputs?.[nodeId];
  const error = runState?.node_errors?.[nodeId];
  const duration = runState?.node_durations_ms?.[nodeId];
  const usage = runState?.node_usage?.[nodeId];

  if (!runState) {
    return (
      <div className="flex-1 px-4 py-6 text-center text-11 text-[var(--color-text-tertiary)]">
        尚未运行过。
      </div>
    );
  }

  const renderVal = (v: unknown): string => {
    if (v === undefined || v === null) return "—";
    if (typeof v === "string") return v;
    try {
      return JSON.stringify(v, null, 2);
    } catch {
      return String(v);
    }
  };

  return (
    <div className="flex-1 space-y-4 overflow-y-auto px-4 py-3">
      {error ? (
        <div className="rounded-md bg-[var(--color-error-subtle)] px-3 py-2 text-12 text-[var(--color-error)]">
          {error}
        </div>
      ) : (
        <>
          <div>
            <div className="mb-1 text-11 font-semibold text-[var(--color-text-secondary)]">输出</div>
            <pre className="max-h-56 overflow-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] px-3 py-2 text-11 leading-relaxed text-[var(--color-text-secondary)]">
              {renderVal(output)}
            </pre>
          </div>
          <div className="flex flex-wrap gap-x-4 gap-y-1 text-11 text-[var(--color-text-tertiary)]">
            {duration !== undefined && (
              <span>
                耗时：<span className="font-semibold text-[var(--color-text-secondary)]">{fmtDuration(duration)}</span>
              </span>
            )}
            {usage && usage.total_tokens > 0 && (
              <span>
                Tokens：<span className="font-semibold text-[var(--color-text-secondary)]">{usage.total_tokens.toLocaleString()}</span>
              </span>
            )}
          </div>
        </>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// 错误策略编辑（对齐 Dify error_handle：失败分支 / 默认值 / 重试配置）
// 策略与默认值存 config 顶层 error_strategy / default_value；重试存 retry_config。
// ---------------------------------------------------------------------------

interface DefaultValueRow {
  key: string;
  value?: unknown;
}

function ErrorHandlingEditor({
  config,
  setConfig,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
}) {
  const strategy = typeof config.error_strategy === "string" ? config.error_strategy : "none";
  const retry = (config.retry_config ?? {}) as {
    retry_enabled?: boolean;
    max_retries?: number;
    retry_interval?: number;
  };
  const defaults = (Array.isArray(config.default_value) ? config.default_value : []) as DefaultValueRow[];

  const setStrategy = (next: string) => {
    if (next === "none") {
      setConfig({ error_strategy: undefined, default_value: undefined });
    } else if (next === "fail-branch") {
      setConfig({ error_strategy: "fail-branch", default_value: undefined });
    } else {
      setConfig({
        error_strategy: "default-value",
        default_value: defaults.length > 0 ? defaults : [{ key: "text", value: "" }],
      });
    }
  };

  const updateDefaults = (next: DefaultValueRow[]) => {
    setConfig({ default_value: next.length > 0 ? next : undefined });
  };

  return (
    <div className="mt-2 border-t border-[var(--color-border-subtle)] pt-3">
      <Field label="失败策略" hint="节点执行失败（重试耗尽）时的处理方式">
        <select value={strategy} onChange={(e) => setStrategy(e.target.value)} className={inputCls}>
          <option value="none">无（失败即中断流程）</option>
          <option value="fail-branch">失败分支（走 fail-branch 出边）</option>
          <option value="default-value">默认值（以默认值继续执行）</option>
        </select>
      </Field>

      {strategy === "fail-branch" && (
        <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
          节点右侧已出现红色 fail-branch 端口，请从画布连线到错误处理节点。
        </p>
      )}

      {strategy === "default-value" && (
        <Field label="默认值" hint="失败后以这些键值作为节点输出继续执行">
          <div className="space-y-1.5">
            {defaults.map((d, i) => (
              <div key={i} className="flex items-center gap-1.5">
                <input
                  value={d.key}
                  onChange={(e) =>
                    updateDefaults(
                      defaults.map((row, idx) => (idx === i ? { ...row, key: e.target.value } : row)),
                    )
                  }
                  placeholder="输出键"
                  className={`${inputCls} w-24 shrink-0`}
                />
                <input
                  value={typeof d.value === "string" ? d.value : JSON.stringify(d.value ?? "")}
                  onChange={(e) =>
                    updateDefaults(
                      defaults.map((row, idx) => (idx === i ? { ...row, value: e.target.value } : row)),
                    )
                  }
                  placeholder="默认值"
                  className={inputCls}
                />
                <Tooltip content="删除" side="top">
                  <button
                    onClick={() => updateDefaults(defaults.filter((_, idx) => idx !== i))}
                    className="shrink-0 text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)]"
                  >
                    删除
                  </button>
                </Tooltip>
              </div>
            ))}
            <button
              onClick={() => updateDefaults([...defaults, { key: "", value: "" }])}
              className="w-full dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
            >
              + 添加默认值
            </button>
          </div>
        </Field>
      )}

      <div className="rounded-md border border-[var(--color-border-subtle)] p-2.5">
        <label className="flex cursor-pointer items-center gap-2 text-12 text-[var(--color-text-secondary)]">
          <input
            type="checkbox"
            checked={!!retry.retry_enabled}
            onChange={(e) =>
              setConfig({
                retry_config: e.target.checked
                  ? {
                      retry_enabled: true,
                      max_retries: retry.max_retries ?? 3,
                      retry_interval: retry.retry_interval ?? 1000,
                    }
                  : undefined,
              })
            }
            className="accent-[var(--color-accent)]"
          />
          <span className="font-semibold">失败自动重试</span>
        </label>
        {retry.retry_enabled && (
          <div className="mt-2 grid grid-cols-2 gap-2">
            <Field label="重试次数">
              <input
                type="number"
                min="0"
                max="10"
                value={retry.max_retries ?? 3}
                onChange={(e) =>
                  setConfig({
                    retry_config: {
                      ...retry,
                      retry_enabled: true,
                      max_retries: Number(e.target.value),
                    },
                  })
                }
                className={inputCls}
              />
            </Field>
            <Field label="间隔（毫秒）">
              <input
                type="number"
                min="0"
                value={retry.retry_interval ?? 1000}
                onChange={(e) =>
                  setConfig({
                    retry_config: {
                      ...retry,
                      retry_enabled: true,
                      retry_interval: Number(e.target.value),
                    },
                  })
                }
                className={inputCls}
              />
            </Field>
          </div>
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Router / SemanticRouter 条件编辑（分支 → 出边端口，控制流由画布连线决定）
// ---------------------------------------------------------------------------

/** 条件算子选项（value 对齐后端 CondOp；needsRight 控制右值输入显隐）。 */
const COND_OP_OPTIONS: { value: CondOp; label: string; needsRight: boolean }[] = [
  { value: "contains", label: "包含", needsRight: true },
  { value: "not_contains", label: "不包含", needsRight: true },
  { value: "starts_with", label: "开头是", needsRight: true },
  { value: "ends_with", label: "结尾是", needsRight: true },
  { value: "equals", label: "等于", needsRight: true },
  { value: "not_equals", label: "不等于", needsRight: true },
  { value: "is_empty", label: "为空", needsRight: false },
  { value: "is_not_empty", label: "不为空", needsRight: false },
  { value: "gt", label: "大于", needsRight: true },
  { value: "lt", label: "小于", needsRight: true },
  { value: "gte", label: "大于等于", needsRight: true },
  { value: "lte", label: "小于等于", needsRight: true },
];

/** 空条件（默认包含算子）。 */
function emptyCond(): RouterCond {
  return { left_ref: "", operator: "contains", right_value: "" };
}

/** 右值 → 输入框文本（字符串直取，其余 JSON 序列化）。 */
function rightAsText(v: unknown): string {
  if (v == null) return "";
  if (typeof v === "string") return v;
  return JSON.stringify(v);
}

/** 条件组编辑（组内 AND/OR 汇聚 + 条件行：左值引用 / 算子 / 右值常量）。 */
function ConditionGroupEditor({
  group,
  nodes,
  currentNodeId,
  onJumpToNode,
  onChange,
}: {
  group: RouterGroup;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
  onChange: (next: RouterGroup) => void;
}) {
  const conds = group.conditions ?? [];
  const updateConds = (next: RouterCond[]) => onChange({ ...group, conditions: next });
  const patchCond = (i: number, patch: Partial<RouterCond>) =>
    updateConds(conds.map((c, idx) => (idx === i ? { ...c, ...patch } : c)));

  return (
    <div>
      <div className="mb-1 flex items-center gap-1.5">
        <label className="text-11 font-semibold text-[var(--color-text-secondary)]">条件组</label>
        <select
          value={group.logic}
          onChange={(e) => onChange({ ...group, logic: e.target.value as GroupLogic })}
          className={`${inputCls} w-24 py-0.5`}
        >
          <option value="and">且（AND）</option>
          <option value="or">或（OR）</option>
        </select>
      </div>
      <div className="space-y-1.5">
        {conds.map((c, i) => {
          const needsRight = COND_OP_OPTIONS.find((o) => o.value === c.operator)?.needsRight ?? true;
          return (
            <div
              key={i}
              className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5"
            >
              <div className="flex items-center gap-1.5">
                <input
                  value={c.left_ref}
                  onChange={(e) => patchCond(i, { left_ref: e.target.value })}
                  placeholder="上游变量路径（node.var）"
                  className={`${inputCls} min-w-0 flex-1 py-1`}
                />
                <select
                  value={c.operator}
                  onChange={(e) => patchCond(i, { operator: e.target.value as CondOp })}
                  className={`${inputCls} w-24 shrink-0 py-1`}
                >
                  {COND_OP_OPTIONS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </div>
              <div className="flex items-center gap-1.5">
                {needsRight ? (
                  <input
                    value={rightAsText(c.right_value)}
                    onChange={(e) => patchCond(i, { right_value: e.target.value })}
                    placeholder="比较值"
                    className={`${inputCls} min-w-0 flex-1 py-1`}
                  />
                ) : (
                  <span className="min-w-0 flex-1 text-11 text-[var(--color-text-tertiary)]">
                    无需比较值
                  </span>
                )}
                <div className="w-24 shrink-0">
                  <VariablePicker
                    currentNodeId={currentNodeId}
                    nodes={nodes}
                    onInsert={(ref) =>
                      patchCond(i, { left_ref: ref.replace(/^\{\{#/, "").replace(/#\}$/, "") })
                    }
                    onJumpToNode={onJumpToNode}
                  />
                </div>
                <Tooltip content="删除条件" side="top">
                  <button
                    onClick={() => updateConds(conds.filter((_, idx) => idx !== i))}
                    aria-label="删除条件"
                    className="shrink-0 text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)]"
                  >
                    ×
                  </button>
                </Tooltip>
              </div>
            </div>
          );
        })}
      </div>
      <button
        onClick={() => updateConds([...conds, emptyCond()])}
        className="mt-1 w-full dropzone py-1 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
      >
        + 添加条件
      </button>
    </div>
  );
}

/** 变量赋值编辑器（对齐 Dify variable-assigner 直线简化）：赋值内容支持
 *  常量与 {{#node.var#}} 模板引用；可选写回会话变量（跨 run 存续）。 */
function AssignConfigEditor({
  config,
  setConfig,
  nodes,
  currentNodeId,
  onJumpToNode,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
}) {
  const writeTo = typeof config.write_to === "string" ? config.write_to : "";
  const rawValue = config.value;
  const valueText =
    typeof rawValue === "string"
      ? rawValue
      : rawValue === undefined || rawValue === null
        ? ""
        : JSON.stringify(rawValue);
  const writeInvalid = writeTo !== "" && !isValidOutputName(writeTo);

  return (
    <>
      <Field label="赋值内容" hint="常量或 {{#node.var#}} 模板引用，作为 value 输出注入下游">
        <textarea
          value={valueText}
          onChange={(e) => setConfig({ value: e.target.value })}
          rows={4}
          className={`${inputCls} resize-y font-mono`}
        />
        <div className="mt-1.5 w-28">
          <VariablePicker
            currentNodeId={currentNodeId}
            nodes={nodes}
            onInsert={(ref) => setConfig({ value: `${valueText}${ref}` })}
            onJumpToNode={onJumpToNode}
          />
        </div>
      </Field>
      <Field
        label="写回会话变量"
        hint="可选：把该值写入会话变量（跨 run 存续），下游经 {{#conversation.名#}} 引用"
      >
        <input
          value={writeTo}
          onChange={(e) => setConfig({ write_to: e.target.value || null })}
          placeholder="变量名（如 count）"
          className={`${inputCls} ${writeInvalid ? "border-[var(--color-error)]/60 focus:border-[var(--color-error)]" : ""}`}
        />
      </Field>
    </>
  );
}

/** 变量聚合编辑器（对齐 Dify variable-aggregator）：sources 为变量池取值路径
 *  列表，执行按数组顺序取首个非 Null 值输出为 output；顺序即取值优先级，
 *  支持变量选择器插入与上下移动。 */
function AggregatorConfigEditor({
  config,
  setConfig,
  nodes,
  currentNodeId,
  onJumpToNode,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
}) {
  const sources = (Array.isArray(config.sources) ? config.sources : []) as string[][];
  const update = (next: string[][]) => setConfig({ sources: next });
  const patch = (i: number, sel: string[]) =>
    update(sources.map((s, idx) => (idx === i ? sel : s)));
  const move = (i: number, dir: -1 | 1) => {
    const j = i + dir;
    if (j < 0 || j >= sources.length) return;
    const next = [...sources];
    [next[i], next[j]] = [next[j], next[i]];
    update(next);
  };

  return (
    <>
      <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
        多分支汇入时按顺序取首个非空值输出（未执行的分支节点不在变量池中，天然跳过）；常用于 Router/Loop 分支结果的归一。
      </p>
      <Field label="变量来源" hint="按数组顺序取首个非空值作为 output 输出；全部为空时输出 Null">
        <div className="space-y-1.5">
          {sources.map((sel, i) => (
            <div key={i} className="flex items-center gap-1.5">
              <input
                value={sel.join(".")}
                onChange={(e) =>
                  patch(
                    i,
                    e.target.value
                      .split(".")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  )
                }
                placeholder="上游变量路径（node.var）"
                className={`${inputCls} min-w-0 flex-1 py-1`}
              />
              <div className="w-24 shrink-0">
                <VariablePicker
                  currentNodeId={currentNodeId}
                  nodes={nodes}
                  onInsert={(ref) =>
                    patch(
                      i,
                      ref
                        .replace(/^\{\{#/, "")
                        .replace(/#\}$/, "")
                        .split(".")
                        .filter(Boolean),
                    )
                  }
                  onJumpToNode={onJumpToNode}
                />
              </div>
              <div className="flex shrink-0 flex-col">
                <Tooltip content="上移（提高取值优先级）" side="top">
                  <button
                    type="button"
                    onClick={() => move(i, -1)}
                    disabled={i === 0}
                    aria-label="上移（提高取值优先级）"
                    className="rounded p-0.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-30"
                  >
                    <ChevronUp size={11} />
                  </button>
                </Tooltip>
                <Tooltip content="下移（降低取值优先级）" side="top">
                  <button
                    type="button"
                    onClick={() => move(i, 1)}
                    disabled={i === sources.length - 1}
                    aria-label="下移（降低取值优先级）"
                    className="rounded p-0.5 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-30"
                  >
                    <ChevronDown size={11} />
                  </button>
                </Tooltip>
              </div>
              <Tooltip content="删除来源" side="top">
                <button
                  type="button"
                  onClick={() => update(sources.filter((_, idx) => idx !== i))}
                  aria-label="删除来源"
                  className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                >
                  <X size={12} />
                </button>
              </Tooltip>
            </div>
          ))}
          <button
            type="button"
            onClick={() => update([...sources, []])}
            className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
          >
            + 添加来源
          </button>
        </div>
      </Field>
    </>
  );
}

/** 迭代容器配置编辑（对齐 Dify ITERATION：迭代输入/每轮输出选择器 +
 *  并行/轮次错误处理/输出拍平）。路径为变量池点号路径（不带花括号）：
 *  迭代输入在主池解析；每轮输出在子图池解析（引用容器子节点输出）。 */
function IterationConfigEditor({
  config,
  setConfig,
  nodes,
  currentNodeId,
  onJumpToNode,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
}) {
  const nodeMetadata = useOrchestrationStore((s) => s.nodeMetadata);
  const isParallel = config.is_parallel === true;
  const errorMode = (
    typeof config.error_handle_mode === "string" ? config.error_handle_mode : "terminated"
  ) as IterationErrorMode;

  // 每轮子图池候选：容器子节点（迭代开始除外）的输出 → node.var 路径。
  const childVars = nodes
    .filter((n) => n.parentNode === currentNodeId && n.type !== "iteration_start")
    .flatMap((n) => {
      const d = n.data as FlowNodeData;
      const meta = nodeMetadata[d.type];
      return (meta?.outputs ?? []).map((p) => ({
        path: `${n.id}.${p.name}`,
        label: `${d.label} · ${p.name}`,
      }));
    });

  // 模板引用 → 点号路径（复用 VariablePicker 的上游变量发现）。
  const refToPath = (ref: string) =>
    ref.replace(/^\{\{#/, "").replace(/#\}$/, "").trim();

  return (
    <>
      <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
        对数组逐项执行容器内子流程：每轮注入 item/index，输出按序收集为数组。
        从左侧面板拖节点进容器即可添加子步骤。
      </p>
      <Field
        label="迭代输入"
        hint="数组来源路径（node.var），在主变量池解析；缺省或非数组按节点失败处理"
      >
        <div className="flex items-center gap-1.5">
          <input
            value={typeof config.iterator_path === "string" ? config.iterator_path : ""}
            onChange={(e) => setConfig({ iterator_path: e.target.value || undefined })}
            placeholder="上游数组路径（node.var）"
            className={`${inputCls} min-w-0 flex-1 py-1`}
          />
          <div className="w-24 shrink-0">
            <VariablePicker
              currentNodeId={currentNodeId}
              nodes={nodes}
              onInsert={(ref) => setConfig({ iterator_path: refToPath(ref) || undefined })}
              onJumpToNode={onJumpToNode}
            />
          </div>
        </div>
      </Field>
      <Field
        label="每轮输出"
        hint="取值路径在每轮子图池解析（引用容器子节点输出）；缺省取 Null 占位"
      >
        <div className="flex items-center gap-1.5">
          <input
            value={typeof config.output_selector === "string" ? config.output_selector : ""}
            onChange={(e) => setConfig({ output_selector: e.target.value || undefined })}
            placeholder="子节点输出路径（node.var）"
            className={`${inputCls} min-w-0 flex-1 py-1`}
          />
          {childVars.length > 0 && (
            <Tooltip content="从容器子节点输出中选择" wrapperClassName="inline-flex shrink-0">
              <select
                value=""
                onChange={(e) => {
                  if (e.target.value) setConfig({ output_selector: e.target.value });
                }}
                className={`${inputCls} w-24 shrink-0 px-1 py-1`}
              >
                <option value="">选择…</option>
                {childVars.map((v) => (
                  <option key={v.path} value={v.path}>
                    {v.label}
                  </option>
                ))}
              </select>
            </Tooltip>
          )}
        </div>
      </Field>
      <Field label="执行模式" hint="并行时按并行上限并发执行各轮；顺序模式逐轮执行">
        <label className="flex cursor-pointer items-center gap-1.5 text-12 text-[var(--color-text-secondary)]">
          <input
            type="checkbox"
            checked={isParallel}
            onChange={(e) =>
              setConfig({ is_parallel: e.target.checked, ...(e.target.checked ? {} : { parallel_nums: undefined }) })
            }
            className="accent-[var(--color-accent)]"
          />
          并行执行
        </label>
        {isParallel && (
          <input
            type="number"
            min={1}
            max={100}
            value={typeof config.parallel_nums === "number" ? config.parallel_nums : 10}
            onChange={(e) => setConfig({ parallel_nums: Number(e.target.value) || 10 })}
            className={`${inputCls} mt-1.5`}
            placeholder="并行上限（1-100，默认 10）"
          />
        )}
      </Field>
      <Field
        label="轮次错误处理"
        hint="terminated：任一轮失败即整节点失败；continue-on-error：失败轮占位 Null 继续；remove-abnormal-output：失败轮从结果数组剔除"
      >
        <select
          value={errorMode}
          onChange={(e) => setConfig({ error_handle_mode: e.target.value || undefined })}
          className={inputCls}
        >
          <option value="terminated">失败即终止（terminated）</option>
          <option value="continue-on-error">占位继续（continue-on-error）</option>
          <option value="remove-abnormal-output">剔除失败轮（remove-abnormal-output）</option>
        </select>
      </Field>
      <Field label="输出拍平" hint="每轮输出为数组时拍平一层（默认开启，对齐 Dify flatten_output）">
        <label className="flex cursor-pointer items-center gap-1.5 text-12 text-[var(--color-text-secondary)]">
          <input
            type="checkbox"
            checked={config.flatten_output !== false}
            onChange={(e) => setConfig({ flatten_output: e.target.checked })}
            className="accent-[var(--color-accent)]"
          />
          拍平一层
        </label>
      </Field>
    </>
  );
}

/** Router 分支链编辑（对齐 Dify IF_ELSE：if/elif 分支 + 组内条件 + ELSE 默认）。 */
function RouterConfigEditor({
  config,
  setConfig,
  nodes,
  currentNodeId,
  onJumpToNode,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
  nodes: Node[];
  currentNodeId: string;
  onJumpToNode: (nodeId: string) => void;
}) {
  const branches = (Array.isArray(config.branches) ? config.branches : []) as RouterBranch[];
  const updateBranches = (next: RouterBranch[]) => setConfig({ branches: next });

  return (
    <>
      <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
        分支按序求值（if/elif 链），首个命中分支的端口流向下游，全部未命中走 ELSE；分支端口在画布节点上连线。
      </p>
      {branches.map((branch, i) => (
        <div
          key={branch.id}
          className="mb-3 rounded-md border border-[var(--color-border-subtle)] p-2.5"
        >
          <div className="mb-1.5 flex items-center justify-between gap-2">
            <span className="text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
              {i === 0 ? "IF" : "ELIF"} · 分支 {i + 1}
            </span>
            <button
              onClick={() => updateBranches(branches.filter((_, idx) => idx !== i))}
              className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)]"
            >
              删除
            </button>
          </div>
          <Field label="分支名称">
            <input
              value={branch.name ?? ""}
              onChange={(e) =>
                updateBranches(
                  branches.map((b, idx) => (idx === i ? { ...b, name: e.target.value } : b)),
                )
              }
              placeholder="如：付费用户"
              className={inputCls}
            />
          </Field>
          <ConditionGroupEditor
            group={branch.group}
            nodes={nodes}
            currentNodeId={currentNodeId}
            onJumpToNode={onJumpToNode}
            onChange={(group) =>
              updateBranches(branches.map((b, idx) => (idx === i ? { ...b, group } : b)))
            }
          />
        </div>
      ))}
      <button
        onClick={() =>
          updateBranches([
            ...branches,
            {
              id: `br_${Date.now()}`,
              name: "",
              group: { logic: "and", conditions: [emptyCond()] },
            },
          ])
        }
        className="mb-4 w-full dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
      >
        + 添加分支
      </button>
      <p className="mb-4 text-11 text-[var(--color-text-tertiary)]">
        ELSE：全部未命中时的默认流向（画布连线到 ELSE 端口）。
      </p>
    </>
  );
}

function SemanticRouterConfigEditor({
  config,
  setConfig,
}: {
  config: Record<string, unknown>;
  setConfig: (patch: Record<string, unknown>) => void;
}) {
  const branches = (Array.isArray(config.branches) ? config.branches : []) as Array<{
    id?: string;
    intent?: string;
  }>;
  const modelId = typeof config.model_id === "string" ? config.model_id : "";
  const prompt = typeof config.prompt === "string" ? config.prompt : "";

  const updateBranches = (next: typeof branches) => setConfig({ branches: next });

  return (
    <>
      <Field label="路由判定模型">
        <ModelPicker
          value={modelId}
          onChange={(v) => setConfig({ model_id: v || undefined })}
          allowEmpty
          buttonClassName={`${inputCls} flex items-center gap-2 text-left`}
        />
      </Field>
      <Field label="路由判断逻辑" hint="指导 LLM 如何进行意图识别">
        <textarea
          value={prompt}
          onChange={(e) => setConfig({ prompt: e.target.value })}
          rows={3}
          className={`${inputCls} resize-y`}
        />
      </Field>
      <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
        命中分支经画布连线的对应端口（分支 ID）流向下游，无独立目标配置。
      </p>
      {branches.map((branch, i) => (
        <div
          key={branch.id ?? i}
          className="mb-3 rounded-md border border-[var(--color-border-subtle)] p-2.5"
        >
          <div className="mb-1.5 flex items-center justify-between">
            <span className="text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
              分支 {i + 1}
            </span>
            <button
              onClick={() => updateBranches(branches.filter((_, idx) => idx !== i))}
              className="text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)]"
            >
              删除
            </button>
          </div>
          <Field label="意图描述">
            <input
              value={branch.intent ?? ""}
              onChange={(e) =>
                updateBranches(
                  branches.map((b, idx) => (idx === i ? { ...b, intent: e.target.value } : b)),
                )
              }
              placeholder="例如：涉及请假"
              className={inputCls}
            />
          </Field>
        </div>
      ))}
      <button
        onClick={() => updateBranches([...branches, { id: `br_${Date.now()}`, intent: "" }])}
        className="mb-4 w-full dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
      >
        + 添加意图分支
      </button>
    </>
  );
}
