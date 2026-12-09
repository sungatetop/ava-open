import React from "react";
import { useCreativeStore } from "../../../store/creativeStore";
import { CreativeNodeType, NODE_TYPE_METADATA } from "../../../types/creativeCanvas";
import { getSupportedTaskTypes } from "../../../utils/nodeModelFilter";
import { NodeInputHandles, NodeOutputHandles, NodeDeleteButton } from "./NodeHandles";
import { NodeStatus } from "../../../types/creativeCanvas";

interface NodeFrameProps {
  nodeType: CreativeNodeType;
  selected: boolean;
  status?: NodeStatus;
  progress?: number;
  onDelete?: () => void;
  children: React.ReactNode;
}

const ICONS: Record<string, React.ReactNode> = {
  Type: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polyline points="4 7 4 4 20 4 20 7"/><line x1="9" y1="20" x2="15" y2="20"/><line x1="12" y1="4" x2="12" y2="20"/></svg>,
  Image: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="8.5" cy="8.5" r="1.5"/><path d="m21 15-5-5L5 21"/></svg>,
  AudioLines: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/></svg>,
  Video: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="m22 8-6 4 6 4V8Z"/><rect x="2" y="6" width="14" height="12" rx="2"/></svg>,
  Wand2: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="m21.64 3.64-1.28-1.28a1.21 1.21 0 0 0-1.72 0L2.36 18.64a1.21 1.21 0 0 0 0 1.72l1.28 1.28a1.2 1.2 0 0 0 1.72 0L21.64 5.36a1.2 1.2 0 0 0 0-1.72Z"/><path d="m14 7 3 3"/><path d="M5 6v4M7 4h4"/><path d="M17 16v4M19 18h-4"/></svg>,
  Layers: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z"/><path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65"/><path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65"/></svg>,
  Pencil: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/></svg>,
  Film: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="2" y="2" width="20" height="20" rx="2.18"/><path d="M7 2v20M17 2v20M2 12h20M2 7h5M2 17h5M17 17h5M17 7h5"/></svg>,
  Scissors: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="6" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M20 4 8.12 15.88M14.47 14.48 20 20M8.12 8.12 12 12"/></svg>,
  RefreshCw: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M3 21v-5h5"/></svg>,
  Mic: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/></svg>,
  User: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/></svg>,
  Smile: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="10"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><line x1="9" y1="9" x2="9.01" y2="9"/><line x1="15" y1="9" x2="15.01" y2="9"/></svg>,
  FileOutput: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6"/><path d="M12 18v-6"/><path d="m9 15 3 3 3-3"/></svg>,
  Eye: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></svg>,
  Headphones: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/></svg>,
  FileText: <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/></svg>,
};

export function NodeFrame({ nodeType, selected, status = "idle", progress, onDelete, children }: NodeFrameProps) {
  const meta = NODE_TYPE_METADATA[nodeType];
  const color = meta.color;
  const borderColor = selected
    ? "var(--color-accent)"
    : status === "running"
    ? "var(--orch-blue)"
    : status === "completed"
    ? "var(--color-success)"
    : status === "error"
    ? "var(--color-error)"
    : "var(--color-border-default)";

  return (
    <div
      className="relative min-w-[220px] rounded-lg border-2 transition-colors bg-[var(--color-bg-panel)]"
      style={{ borderColor }}
    >
      <NodeInputHandles nodeType={nodeType} />
      <div className="flex items-center gap-2 px-2.5 py-1.5 border-b border-[var(--color-border-default)]">
        <div className="w-5 h-5 rounded flex items-center justify-center" style={{ background: `${color}22` }}>
          <span style={{ color }}>{ICONS[meta.icon] || ICONS.Type}</span>
        </div>
        <span className="text-xs font-medium text-[var(--color-text-primary)] flex-1">{meta.label}</span>
        {status === "running" && (
          <span className="flex items-center gap-1 text-11 text-[var(--orch-blue)]">
            <svg className="animate-spin" width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="3"><path d="M21 12a9 9 0 1 1-6.2-8.56"/></svg>
            {progress ?? ""}
          </span>
        )}
        {status === "completed" && (
          <span className="text-11 text-[var(--color-success)]">完成</span>
        )}
        {status === "error" && (
          <span className="text-11 text-[var(--color-error)]">失败</span>
        )}
        {selected && onDelete && <NodeDeleteButton onDelete={onDelete} />}
      </div>
      <div className="p-2 space-y-2">{children}</div>
      <NodeOutputHandles nodeType={nodeType} />
    </div>
  );
}

/** 通用字段标签 */
export function FieldLabel({ children }: { children: React.ReactNode }) {
  return (
    <label className="block text-11 font-medium text-[var(--color-text-secondary)] mb-1">{children}</label>
  );
}

/** 通用下拉选择 */
export function SelectField({
  value,
  options,
  onChange,
  placeholder,
  disabled,
}: {
  value: string;
  options: { value: string; label: string }[];
  onChange: (v: string) => void;
  placeholder?: string;
  disabled?: boolean;
}) {
  return (
    <select
      value={value}
      disabled={disabled}
      onChange={(e) => onChange(e.target.value)}
      className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)] disabled:opacity-50"
    >
      {placeholder && <option value="">{placeholder}</option>}
      {options.map((o) => (
        <option key={o.value} value={o.value}>{o.label}</option>
      ))}
    </select>
  );
}

/** 供应商 + 模型选择器（生成节点共用），支持「继承默认 / 手动指定」 */
export function ProviderModelSelect({
  nodeType,
  providerId,
  model,
  onProviderChange,
  onModelChange,
}: {
  nodeType: CreativeNodeType;
  providerId: string;
  model: string;
  onProviderChange: (p: string) => void;
  onModelChange: (m: string) => void;
}) {
  const providers = useCreativeStore((s) => s.providers);
  const modelsByProvider = useCreativeStore((s) => s.modelsByProvider);
  const taskDefaults = useCreativeStore((s) => s.taskDefaults);
  const taskTypes = getSupportedTaskTypes(nodeType);
  const taskType = taskTypes[0];

  // 继承的任务默认配置
  const inherited = taskType ? taskDefaults[taskType] : undefined;
  const ttMatch = (m: { task_abilities?: string[] }) =>
    taskTypes.length === 0 ? true : taskTypes.some((tt) => m.task_abilities?.includes(tt));

  const availableProviders = providers.filter((p) => {
    const models = modelsByProvider[p.id] || [];
    return models.some(ttMatch);
  });

  const currentProvider = availableProviders.find((p) => p.id === providerId);
  const availableModels = currentProvider
    ? (modelsByProvider[currentProvider.id] || []).filter(ttMatch)
    : [];

  const useInherited = !providerId && !model && !!inherited?.provider && !!inherited?.model;

  return (
    <>
      {inherited?.provider && inherited?.model && (
        <button
          type="button"
          onClick={() => {
            onProviderChange(inherited!.provider);
            onModelChange(inherited!.model);
          }}
          className="w-full text-left px-2.5 py-1.5 rounded border border-dashed border-[var(--color-accent)]/40 bg-[var(--color-accent)]/5 text-11 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/10"
        >
          {useInherited ? "正在使用默认配置 ✓" : `使用默认：${inherited.provider} / ${inherited.model}`}
        </button>
      )}
      <div>
        <FieldLabel>供应商{useInherited ? "（默认）" : ""}</FieldLabel>
        <SelectField
          value={providerId}
          placeholder={availableProviders.length === 0 ? "选择供应商..." : "选择供应商..."}
          disabled={availableProviders.length === 0}
          onChange={(v) => {
            onProviderChange(v);
          }}
          options={availableProviders.map((p) => ({ value: p.id, label: p.name }))}
        />
        {availableProviders.length === 0 && (
          <p className="mt-1 text-11 text-[var(--color-text-tertiary)]">该任务类型暂无可用供应商</p>
        )}
      </div>
      <div>
        <FieldLabel>模型{useInherited ? "（默认）" : ""}</FieldLabel>
        <SelectField
          value={model}
          placeholder={currentProvider ? "选择模型..." : "请先选择供应商"}
          disabled={!currentProvider}
          onChange={onModelChange}
          options={availableModels.map((m) => ({ value: m.model_id, label: m.name || m.model_id }))}
        />
      </div>
    </>
  );
}
