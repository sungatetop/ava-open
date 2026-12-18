// 添加模型弹窗的高级配置子表单（纯移动自 AddModelModal.tsx，逻辑不变）。
// 窗口快捷档位 + 工具轮数 + 视觉 + 思考 + 采样（P1-g-1 / P1-g-2 同款，继承分支与
// 自定义模型分支共用）。

import { ChevronDown } from "lucide-react";
import { inputCls } from "./modelFormMeta";

const INPUT_PRESETS = ["128k", "256k", "512k", "1M"] as const;
const OUTPUT_PRESETS = ["4k", "16k", "32k", "128k"] as const;
const EFFORT_LEVELS = ["off", "low", "medium", "high", "xhigh", "max"] as const;

function presetToTokens(v: string): number {
  const n = Number(String(v).replace(/[kKmM]/g, ""));
  if (/m$/i.test(v)) return n * 1_000_000;
  if (/k$/i.test(v)) return n * 1024;
  return n;
}

/** 高级配置共用子表单（P1-g-1 / P1-g-2 同款）：窗口快捷档位 + 工具轮数 + 视觉 + 思考 + 采样。 */
export function AdvancedSection(props: {
  open: boolean;
  onToggle: () => void;
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
  topK: number | null;
  onChange: (patch: {
    winIn?: number | null;
    winOut?: number | null;
    maxToolRounds?: number | null;
    vision?: boolean;
    thinking?: string;
    temperature?: number | null;
    topP?: number | null;
    topK?: number | null;
  }) => void;
}) {
  if (!props.open) {
    return (
      <button
        type="button"
        onClick={props.onToggle}
        className="flex cursor-pointer items-center gap-1 text-xs font-semibold text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
      >
        <ChevronDown size={13} className="-rotate-90" /> 高级配置
      </button>
    );
  }
  return (
    <div className="space-y-3 surface-inset-row">
      <button
        type="button"
        onClick={props.onToggle}
        className="flex cursor-pointer items-center gap-1 text-xs font-semibold text-[var(--color-text-secondary)]"
      >
        <ChevronDown size={13} /> 高级配置
      </button>
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">上下文输入窗口</label>
          <div className="mb-1 flex gap-1">
            {INPUT_PRESETS.map((p) => (
              <button key={p} type="button" onClick={() => props.onChange({ winIn: presetToTokens(p) })}
                className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]">
                {p}
              </button>
            ))}
          </div>
          <input type="number" value={props.winIn ?? ""} onChange={(e) => props.onChange({ winIn: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">上下文输出窗口</label>
          <div className="mb-1 flex gap-1">
            {OUTPUT_PRESETS.map((p) => (
              <button key={p} type="button" onClick={() => props.onChange({ winOut: presetToTokens(p) })}
                className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]">
                {p}
              </button>
            ))}
          </div>
          <input type="number" value={props.winOut ?? ""} onChange={(e) => props.onChange({ winOut: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
      </div>
      <div className="grid grid-cols-3 items-end gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">工具调用轮数</label>
          <input type="number" min={1} value={props.maxToolRounds ?? ""} onChange={(e) => props.onChange({ maxToolRounds: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="默认 500" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">思考强度</label>
          <select value={props.thinking} onChange={(e) => props.onChange({ thinking: e.target.value })} className={inputCls}>
            <option value="default">跟随默认</option>
            {EFFORT_LEVELS.map((lv) => (
              <option key={lv} value={lv}>{lv}</option>
            ))}
          </select>
        </div>
        <label className="flex h-9 cursor-pointer items-center gap-2 text-xs font-medium text-[var(--color-text-secondary)]">
          <input type="checkbox" checked={props.vision} onChange={(e) => props.onChange({ vision: e.target.checked })} className="h-3.5 w-3.5 accent-[var(--color-accent)]" />
          支持图片输入
        </label>
      </div>
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">Temperature</label>
          <input type="number" min={0} max={2} step="0.01" value={props.temperature ?? ""} onChange={(e) => props.onChange({ temperature: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">Top P</label>
          <input type="number" min={0} max={1} step="0.01" value={props.topP ?? ""} onChange={(e) => props.onChange({ topP: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">Top K</label>
          <input type="number" min={1} max={100} step="1" value={props.topK ?? ""} onChange={(e) => props.onChange({ topK: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
      </div>
    </div>
  );
}
