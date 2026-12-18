// 属性面板的控制流配置编辑器：错误策略 / 条件组 / 变量赋值 / 变量聚合 /
// 迭代容器 / Router 分支 / 语义路由。
// 从 PropertyPanel 抽出（P1-2 文件规模治理），纯受控组件，状态由父级 config 持有。
import { ChevronDown, ChevronUp, X } from "lucide-react";
import type { Node } from "reactflow";
import { ModelPicker } from "../../settings/model/ModelPicker";
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import type {
  CondOp,
  FlowNodeData,
  GroupLogic,
  IterationErrorMode,
  RouterBranch,
  RouterCond,
  RouterGroup,
} from "../../../types/orchestration";
import { Tooltip } from "../../common/Tooltip";
import { VariablePicker } from "./VariablePicker";
import { isValidOutputName } from "./PropertyPanelOutputs";
import { Field, inputCls } from "./propertyPanelUi";

interface DefaultValueRow {
  key: string;
  value?: unknown;
}

/** 错误策略编辑（对齐 Dify error_handle：失败分支 / 默认值 / 重试配置）。
 *  策略与默认值存 config 顶层 error_strategy / default_value；重试存 retry_config。 */
export function ErrorHandlingEditor({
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
                    updateDefaults(defaults.map((row, idx) => (idx === i ? { ...row, key: e.target.value } : row)))
                  }
                  placeholder="输出键"
                  className={`${inputCls} w-24 shrink-0`}
                />
                <input
                  value={typeof d.value === "string" ? d.value : JSON.stringify(d.value ?? "")}
                  onChange={(e) =>
                    updateDefaults(defaults.map((row, idx) => (idx === i ? { ...row, value: e.target.value } : row)))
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
                    retry_config: { ...retry, retry_enabled: true, max_retries: Number(e.target.value) },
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
                    retry_config: { ...retry, retry_enabled: true, retry_interval: Number(e.target.value) },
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
export function emptyCond(): RouterCond {
  return { left_ref: "", operator: "contains", right_value: "" };
}

/** 右值 → 输入框文本（字符串直取，其余 JSON 序列化）。 */
function rightAsText(v: unknown): string {
  if (v == null) return "";
  if (typeof v === "string") return v;
  return JSON.stringify(v);
}

/** 条件组编辑（组内 AND/OR 汇聚 + 条件行：左值引用 / 算子 / 右值常量）。 */
export function ConditionGroupEditor({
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
            <div key={i} className="space-y-1 surface-inset-row bg-[var(--color-bg-settings-soft)]/50 p-1.5">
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
                  <span className="min-w-0 flex-1 text-11 text-[var(--color-text-tertiary)]">无需比较值</span>
                )}
                <div className="w-24 shrink-0">
                  <VariablePicker
                    currentNodeId={currentNodeId}
                    nodes={nodes}
                    onInsert={(ref) => patchCond(i, { left_ref: ref.replace(/^\{\{#/, "").replace(/#\}$/, "") })}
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
export function AssignConfigEditor({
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
    typeof rawValue === "string" ? rawValue : rawValue === undefined || rawValue === null ? "" : JSON.stringify(rawValue);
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
export function AggregatorConfigEditor({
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
  const patch = (i: number, sel: string[]) => update(sources.map((s, idx) => (idx === i ? sel : s)));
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
export function IterationConfigEditor({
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
  const refToPath = (ref: string) => ref.replace(/^\{\{#/, "").replace(/#\}$/, "").trim();

  return (
    <>
      <p className="mb-3 text-11 text-[var(--color-text-tertiary)]">
        对数组逐项执行容器内子流程：每轮注入 item/index，输出按序收集为数组。
        从左侧面板拖节点进容器即可添加子步骤。
      </p>
      <Field label="迭代输入" hint="数组来源路径（node.var），在主变量池解析；缺省或非数组按节点失败处理">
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
      <Field label="每轮输出" hint="取值路径在每轮子图池解析（引用容器子节点输出）；缺省取 Null 占位">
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
export function RouterConfigEditor({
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
        <div key={branch.id} className="mb-3 rounded-md border border-[var(--color-border-subtle)] p-2.5">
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
                updateBranches(branches.map((b, idx) => (idx === i ? { ...b, name: e.target.value } : b)))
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
            onChange={(group) => updateBranches(branches.map((b, idx) => (idx === i ? { ...b, group } : b)))}
          />
        </div>
      ))}
      <button
        onClick={() =>
          updateBranches([
            ...branches,
            { id: `br_${Date.now()}`, name: "", group: { logic: "and", conditions: [emptyCond()] } },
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

export function SemanticRouterConfigEditor({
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
        <div key={branch.id ?? i} className="mb-3 rounded-md border border-[var(--color-border-subtle)] p-2.5">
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
                updateBranches(branches.map((b, idx) => (idx === i ? { ...b, intent: e.target.value } : b)))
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
