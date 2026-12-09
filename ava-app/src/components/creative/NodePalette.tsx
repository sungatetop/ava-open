import React from "react";
import { NODE_CATEGORIES, CreativeNodeType, NODE_TYPE_METADATA } from "../../types/creativeCanvas";
import { Tooltip } from "../common/Tooltip";

interface NodePaletteProps {
  onAddNode: (nodeType: CreativeNodeType) => void;
}

const ICONS: Record<string, React.ReactNode> = {
  Type: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polyline points="4 7 4 4 20 4 20 7"/><line x1="9" y1="20" x2="15" y2="20"/><line x1="12" y1="4" x2="12" y2="20"/></svg>,
  Image: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="8.5" cy="8.5" r="1.5"/><path d="m21 15-5-5L5 21"/></svg>,
  AudioLines: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/></svg>,
  Video: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="m22 8-6 4 6 4V8Z"/><rect x="2" y="6" width="14" height="12" rx="2"/></svg>,
  Wand2: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="m21.64 3.64-1.28-1.28a1.21 1.21 0 0 0-1.72 0L2.36 18.64a1.21 1.21 0 0 0 0 1.72l1.28 1.28a1.2 1.2 0 0 0 1.72 0L21.64 5.36a1.2 1.2 0 0 0 0-1.72Z"/><path d="m14 7 3 3"/><path d="M5 6v4M7 4h4"/><path d="M17 16v4M19 18h-4"/></svg>,
  FileOutput: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6"/><path d="M12 18v-6"/><path d="m9 15 3 3 3-3"/></svg>,
  Eye: <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></svg>,
};

export function NodePalette({ onAddNode }: NodePaletteProps) {
  return (
    <div className="h-full flex flex-col">
      <div className="px-2 py-3 text-center">
        <h3 className="text-11 font-semibold text-[var(--color-text-tertiary)] tracking-wide">节点</h3>
      </div>
      <div className="flex-1 overflow-y-auto px-2 pb-2 space-y-3">
        {NODE_CATEGORIES.map((category) => (
          <div key={category.id}>
            <h4 className="text-11 font-medium text-[var(--color-text-tertiary)] mb-1.5 text-center">{category.label}</h4>
            <div className="flex flex-col gap-1.5 items-center">
              {category.nodeTypes.map((nodeType) => {
                const meta = NODE_TYPE_METADATA[nodeType];
                return (
                  <Tooltip
                    key={nodeType}
                    content={`${meta.label}：${meta.description}`}
                    variant="multiline"
                    side="right"
                  >
                    <button
                      onClick={() => onAddNode(nodeType)}
                      aria-label={`添加${meta.label}节点`}
                      className="w-9 h-9 rounded-lg flex items-center justify-center bg-[var(--color-bg-secondary)] border border-[var(--color-border-default)] hover:bg-[var(--color-accent)]/5 active:scale-95 transition-all"
                    >
                      <span style={{ color: meta.color }}>{ICONS[meta.icon]}</span>
                    </button>
                  </Tooltip>
                );
              })}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
