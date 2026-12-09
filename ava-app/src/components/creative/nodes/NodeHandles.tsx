import { Handle, Position } from "reactflow";
import { NodePort, getNodeInputPorts, getNodeOutputPorts } from "../../../types/nodePorts";
import { CreativeNodeType } from "../../../types/creativeCanvas";
import { Tooltip } from "../../common/Tooltip";

/** 节点输入端口（左侧） */
export function NodeInputHandles({ nodeType }: { nodeType: CreativeNodeType }) {
  const ports = getNodeInputPorts(nodeType);
  return (
    <>
      {ports.map((port: NodePort, index: number) => (
        <Handle
          key={port.id}
          type="target"
          position={Position.Left}
          id={port.id}
          className="!w-3 !h-3 !border-2 !border-[var(--color-bg-panel)]"
          style={{ top: `${44 + index * 28}px`, background: handleColor(port.type) }}
        />
      ))}
    </>
  );
}

/** 节点输出端口（右侧） */
export function NodeOutputHandles({ nodeType }: { nodeType: CreativeNodeType }) {
  const ports = getNodeOutputPorts(nodeType);
  return (
    <>
      {ports.map((port: NodePort, index: number) => (
        <Handle
          key={port.id}
          type="source"
          position={Position.Right}
          id={port.id}
          className="!w-3 !h-3 !border-2 !border-[var(--color-bg-panel)]"
          style={{ top: `${44 + index * 28}px`, background: handleColor(port.type) }}
        />
      ))}
    </>
  );
}

function handleColor(type: string): string {
  switch (type) {
    case "image": return "var(--orch-purple)";
    case "video": return "var(--orch-blue)";
    case "audio": return "var(--orch-cyan)";
    case "text": return "var(--color-accent)";
    default: return "var(--color-text-tertiary)";
  }
}

/** 节点删除按钮（选中时显示） */
export function NodeDeleteButton({ onDelete }: { onDelete: () => void }) {
  return (
    <Tooltip content="删除节点" side="top" wrapperClassName="inline-flex shrink-0">
      <button
        onClick={(e) => { e.stopPropagation(); onDelete(); }}
        aria-label="删除节点"
        className="grid h-5 w-5 shrink-0 place-items-center rounded text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
      >
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"><path d="M18 6 6 18M6 6l12 12"/></svg>
      </button>
    </Tooltip>
  );
}
