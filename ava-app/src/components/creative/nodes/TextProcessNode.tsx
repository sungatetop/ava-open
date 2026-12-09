import React from "react";
import { NodeProps } from "reactflow";
import { NodeFrame, FieldLabel, SelectField } from "./NodeFrame";
import { useCreativeStore } from "../../../store/creativeStore";
import { NodeData } from "../../../types/creativeCanvas";
import { TEXT_OPERATIONS } from "../../../constants/nodeConfigs";

/**
 * 文本处理节点
 *
 * 对上游文本节点输入的文本执行摘要/翻译/重写等操作。
 * 走 ava-server 的 LLM，无需供应商/模型选择。
 */
export function TextProcessNode({ data, selected, id }: NodeProps<NodeData>) {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  const config = data.config || {};
  const setConfig = (patch: Record<string, any>) =>
    updateNode(id, { data: { ...data, config: { ...config, ...patch } } });

  const currentOp = TEXT_OPERATIONS.find((op) => op.id === (config.operation || "summarize"));

  return (
    <NodeFrame nodeType="text_process" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <div>
        <FieldLabel>操作</FieldLabel>
        <SelectField
          value={config.operation || "summarize"}
          onChange={(v) => setConfig({ operation: v })}
          options={TEXT_OPERATIONS.map((op) => ({ value: op.id, label: op.label }))}
        />
        {currentOp && (
          <p className="mt-1 text-11 text-[var(--color-text-tertiary)]">{currentOp.desc}</p>
        )}
      </div>

      <p className="text-11 text-[var(--color-text-tertiary)] leading-relaxed">
        连接输入文本节点，将对其文本执行「{currentOp?.label ?? "摘要提取"}」操作。
      </p>
    </NodeFrame>
  );
}

export default React.memo(TextProcessNode);
TextProcessNode.displayName = "TextProcessNode";
