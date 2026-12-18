// 属性面板的变量与输出编辑器：Start 输入变量 / HITL 表单字段 / End 输出变量 / 声明式结构化输出。
// 从 PropertyPanel 抽出（P1-2 文件规模治理），纯受控组件，状态由父级 config 持有。
import { X } from "lucide-react";
import type { Node } from "reactflow";
import type {
  DeclaredOutputDef,
  EndOutputDef,
  HumanField,
  HumanFieldType,
  OutputFailureAction,
  OutputVarType,
  StartVariableDef,
  StartVarType,
} from "../../../types/orchestration";
import { Tooltip } from "../../common/Tooltip";
import { VariablePicker } from "./VariablePicker";
import { Field, inputCls } from "./propertyPanelUi";

/** 声明输出名合法性（对齐后端 ^[A-Za-z_][A-Za-z0-9_]*$）。 */
export function isValidOutputName(name: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(name);
}

/** Start 输入变量行编辑（对齐 Dify Start 节点 variables：名称/类型/必填）。
 *  text 变量经 `{{#节点.变量名#}}` 模板引用；image 变量传本地路径，运行时
 *  系统级注入多模态输入（sys.files 语义）。全部删除即回到旧 content 语义。 */
export function StartVariablesEditor({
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

/** HITL 表单字段行编辑（对齐 Dify human_input variables：键/显示名/类型/必填）。
 *  select 类型展开候选值编辑（每行一个）；提交 values 以 key 为键，节点输出
 *  `{fields: values}` 后经 `{{#节点.fields.键#}}` 模板引用。 */
export function HumanFieldsEditor({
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
          <div key={i} className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5">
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
                  onClick={() => onChange(fields.length > 1 ? fields.filter((_, idx) => idx !== i) : undefined)}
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
              { key: `field_${fields.length + 1}`, label: "", field_type: "paragraph", required: false },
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
export function EndOutputsEditor({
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
          <div key={i} className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5">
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
          onClick={() => update([...outputs, { name: `output_${outputs.length + 1}`, value_selector: [] }])}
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
export function DeclaredOutputsEditor({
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
  const updateFailure = (i: number, patch: Partial<NonNullable<DeclaredOutputDef["failure"]>>) => {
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
                    onClick={() => onChange(decls.length > 1 ? decls.filter((_, idx) => idx !== i) : undefined)}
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
                onChange={(e) => update(i, { description: e.target.value || undefined })}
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
                        updateFailure(i, { retry: { enabled: true, max_retries: Number(e.target.value) } })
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
          onClick={() => onChange([...decls, { name: "", type: "string", required: true }])}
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
