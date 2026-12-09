// 上游变量引用选择器：基于图拓扑计算「可用上游变量」（同分支祖先/直连上游的 output），
// 供 Agent prompt / HTTP url 等支持 {{引用}} 的字段插入。点击变量可跳转到产出节点。

import { useMemo, useState } from "react";
import { Braces, LocateFixed } from "lucide-react";
import type { Node } from "reactflow";
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import type { DeclaredOutputDef, FlowNodeData } from "../../../types/orchestration";
import { PopoverPanel } from "../../common/PopoverPanel";
import { Tooltip } from "../../common/Tooltip";

export interface AvailableVar {
  /** 引用文本（形如 {{#节点id.输出名#}}，对齐 Dify 变量引用语法，后端按节点 id 稳定解析）。 */
  ref: string;
  nodeId: string;
  nodeLabel: string;
  output: string;
  dataType: string;
  /** 命名空间虚拟条目（env/conversation，非画布节点，无跳转目标）。 */
  virtual?: boolean;
}

interface VariablePickerProps {
  /** 当前编辑节点 id（用于排除自身，避免自引用）。 */
  currentNodeId: string;
  /** 全部画布节点。 */
  nodes: Node[];
  /** 选中变量后回填引用文本到字段。 */
  onInsert: (ref: string) => void;
  /** 跳转到产出节点。 */
  onJumpToNode: (nodeId: string) => void;
}

/** 计算节点在 DAG 中的全部祖先（沿入边递归，去重）。 */
function collectAncestors(edges: { source: string; target: string }[], startId: string): Set<string> {
  const ancestors = new Set<string>();
  const stack = [startId];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    for (const e of edges) {
      if (e.target === cur && !ancestors.has(e.source)) {
        ancestors.add(e.source);
        stack.push(e.source);
      }
    }
  }
  return ancestors;
}

export function VariablePicker({ currentNodeId, nodes, onInsert, onJumpToNode }: VariablePickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const nodeMetadata = useOrchestrationStore((s) => s.nodeMetadata);
  const graph = useOrchestrationStore((s) => s.currentSession?.graph);
  const conversationVariables = useOrchestrationStore(
    (s) => s.currentSession?.conversation_variables,
  );
  const edges = useOrchestrationStore((s) => s.currentSession?.graph.edges ?? []);

  // 可用上游变量：当前节点的全部祖先节点，取其 outputs；声明结构化输出的
  // 节点（LLM output_schema / Agent declared_outputs）追加 structured.<名> 引用。
  // env/conversation 命名空间（图级/会话级变量）为全局可用，置于列表最前。
  const available = useMemo<AvailableVar[]>(() => {
    const result: AvailableVar[] = [];
    for (const v of graph?.environment_variables ?? []) {
      if (!v.name) continue;
      result.push({
        ref: `{{#env.${v.name}#}}`,
        nodeId: "env",
        nodeLabel: "环境变量",
        output: v.name,
        dataType: "env",
        virtual: true,
      });
    }
    for (const name of Object.keys(conversationVariables ?? {})) {
      result.push({
        ref: `{{#conversation.${name}#}}`,
        nodeId: "conversation",
        nodeLabel: "会话变量",
        output: name,
        dataType: "conversation",
        virtual: true,
      });
    }
    const ancestors = collectAncestors(
      edges.map((e) => ({ source: e.source, target: e.target })),
      currentNodeId,
    );
    for (const n of nodes) {
      if (!ancestors.has(n.id)) continue;
      const d = n.data as FlowNodeData;
      const meta = nodeMetadata[d.type];
      for (const out of meta?.outputs ?? []) {
        result.push({
          ref: `{{#${n.id}.${out.name}#}}`,
          nodeId: n.id,
          nodeLabel: d.label,
          output: out.name,
          dataType: out.data_type,
        });
      }
      const cfg = (d.config ?? {}) as Record<string, unknown>;
      const decls = (
        d.type === "agent"
          ? cfg.declared_outputs
          : d.type === "llm"
            ? cfg.output_schema
            : undefined
      ) as DeclaredOutputDef[] | undefined;
      for (const decl of Array.isArray(decls) ? decls : []) {
        if (typeof decl?.name !== "string" || decl.name === "") continue;
        result.push({
          ref: `{{#${n.id}.structured.${decl.name}#}}`,
          nodeId: n.id,
          nodeLabel: d.label,
          output: `structured.${decl.name}`,
          dataType: decl.type,
        });
      }
    }
    return result;
  }, [nodes, edges, currentNodeId, nodeMetadata, graph, conversationVariables]);

  const filtered = query
    ? available.filter(
        (v) =>
          v.nodeLabel.toLowerCase().includes(query.toLowerCase()) ||
          v.output.toLowerCase().includes(query.toLowerCase()),
      )
    : available;

  return (
    <div className="relative">
      <Tooltip content="插入上游变量引用" wrapperClassName="block w-full">
        <button
          type="button"
          onClick={() => setOpen((v) => !v)}
          className="flex w-full items-center justify-center gap-1 dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          <Braces size={12} />
          插入变量
        </button>
      </Tooltip>

      {open && (
        <div className="fixed inset-0 z-[var(--z-dropdown)-1] cursor-default" onClick={() => setOpen(false)} />
      )}
      <PopoverPanel
        open={open}
        dir="down"
        className="absolute left-0 right-0 top-full z-[var(--z-dropdown)] mt-1 overflow-hidden rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] shadow-lg"
      >
            <input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索上游变量…"
              className="w-full border-b border-[var(--color-border-subtle)] bg-transparent px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
            />
            <div className="max-h-52 overflow-y-auto p-1">
              {filtered.length === 0 ? (
                <p className="px-2 py-3 text-center text-11 text-[var(--color-text-tertiary)]">
                  {available.length === 0 ? "暂无可用上游变量（需先连接上游节点）" : "无匹配变量"}
                </p>
              ) : (
                filtered.map((v, i) => (
                  <div
                    key={`${v.nodeId}_${v.output}_${i}`}
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      onInsert(v.ref);
                      setOpen(false);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        onInsert(v.ref);
                        setOpen(false);
                      }
                    }}
                    className="group flex w-full cursor-pointer items-center justify-between gap-2 rounded px-2 py-1.5 text-left text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]"
                  >
                    <span className="min-w-0 truncate">
                      <span className="font-semibold text-[var(--color-text-primary)]">{v.nodeLabel}</span>
                      <span className="mx-0.5 text-[var(--color-text-tertiary)]">·</span>
                      <span>{v.output}</span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1">
                      <span className="rounded bg-[var(--color-bg-hover)] px-1 text-10 text-[var(--color-text-tertiary)]">
                        {v.dataType}
                      </span>
                      {v.virtual ? null : (
                        <Tooltip content="跳转到节点">
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              onJumpToNode(v.nodeId);
                              setOpen(false);
                            }}
                            aria-label="跳转到节点"
                            className="hidden rounded p-0.5 text-[var(--color-text-tertiary)] hover:text-[var(--color-accent)] group-hover:block"
                          >
                            <LocateFixed size={10} />
                          </button>
                        </Tooltip>
                      )}
                    </span>
                  </div>
                ))
              )}
            </div>
      </PopoverPanel>
    </div>
  );
}
