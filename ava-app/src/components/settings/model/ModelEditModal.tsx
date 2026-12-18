// 编辑模型弹窗（impl-plan §2.8 P1-g-5）：PATCH /v1/models/{id} 化。
// 五组字段重排：① 基本信息（服务商/Model ID 只读 + 展示名 + kind）
// ② 请求配置（协议/地址「继承 or 覆盖」三态 + 密钥重写）③ 能力与上下文
// ④ 价格与采样 ⑤ 启用开关。保存 = 只提交改动字段（白名单 diff），未动字段不进 body。
import { useEffect, useState } from "react";
import { RotateCcw, Save, X } from "lucide-react";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";
import type { ModelCapsDTO, ModelKind, ModelPrice, PatchModelBody, ReasoningEffort, ReasoningEffortsMap, ModelFamily } from "../../../types/models";
import type { ModelRecordDTO } from "../../../types/models";

type SamplingPatch = { temperature?: number | null; top_p?: number | null; top_k?: number | null };

export interface ModelEditModalProps {
  isOpen: boolean;
  onClose: () => void;
  /** 目标模型记录（PATCH 依据）。 */
  record: ModelRecordDTO | null;
  /** 服务商行默认协议（「继承」选项展示用）。 */
  providerProtocol?: string | null;
  /** 提交白名单 patch（仅改动字段）。 */
  onSave: (patch: PatchModelBody) => void;
}

const KIND_OPTIONS: Array<[ModelKind, string]> = [
  ["chat", "对话"],
  ["embedding", "向量化"],
  ["reranker", "重排"],
  ["image_generation", "图像生成"],
  ["video_generation", "视频生成"],
  ["music_generation", "音乐生成"],
  ["three_d_generation", "3D 生成"],
  ["realtime_chat", "实时对话"],
  ["realtime_asr", "实时语音识别"],
  ["realtime_tts", "实时语音合成"],
  ["realtime_audio_translate", "实时语音翻译"],
  ["asr", "语音识别 (ASR)"],
  ["tts", "语音合成 (TTS)"],
];

const FAMILY_OPTIONS: Array<[ModelFamily, string]> = [
  ["default", "默认"],
  ["gpt5", "GPT-5 系列"],
  ["gemini3", "Gemini-3 系列"],
  ["deepseek4", "Deepseek-4 系列"],
  ["claude", "Claude 系列"],
  ["qwen", "Qwen 系列"],
  ["glm", "GLM 系列"],
  ["kimi", "Kimi 系列"],
  ["minimax", "MiniMax 系列"],
  ["grok", "Grok 系列"],
  ["mistral", "Mistral 系列"],
];

const PROTOCOL_OPTIONS = ["openai", "dashscope", "gemini", "anthropic"] as const;

const INPUT_PRESETS = ["128k", "256k", "512k", "1M"] as const;
const OUTPUT_PRESETS = ["4k", "16k", "32k", "128k"] as const;

const TASK_TYPE_LABEL: Record<string, string> = {
  text_to_image: "文生图",
  text_image_to_image: "图生图",
  image_edit: "图像编辑",
  text_to_video: "文生视频",
  text_image_to_video: "图生视频",
  reference_to_video: "参考生视频",
  video_edit: "视频编辑",
  voice_clone: "声音克隆",
  text_to_speech: "文本转语音",
  music_generation: "音乐生成",
  speech_to_text: "语音转文字",
  text_process: "文本处理",
};

function presetToTokens(v: string): number {
  const n = Number(String(v).replace(/[kKmM]/g, ""));
  if (/m$/i.test(v)) return n * 1_000_000;
  if (/k$/i.test(v)) return n * 1024;
  return n;
}

const inputCls =
  "w-full field px-3 py-2 text-sm font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";
const labelCls = "mb-1.5 block text-xs font-semibold text-[var(--color-text-primary)]";

export function ModelEditModal({ isOpen, onClose, record, providerProtocol, onSave }: ModelEditModalProps) {
  // ── ① 基本信息 ──
  const [displayName, setDisplayName] = useState("");
  const [kind, setKind] = useState<ModelKind>("chat");
  // ── ② 请求配置 ──
  // 协议三态："" = 继承服务商行；具体值 = 覆盖；原始覆盖被清除 → PATCH protocol: null。
  const [protocolSel, setProtocolSel] = useState("");
  const [baseUrlInput, setBaseUrlInput] = useState("");
  const [clearBaseUrl, setClearBaseUrl] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState("");
  // ── ③④ 能力 / 采样 / 价格 ──
  const [tools, setTools] = useState(true);
  const [vision, setVision] = useState(false);
  const [pdf, setPdf] = useState(false);
  const [parallelToolCalls, setParallelToolCalls] = useState(true);
  const [streaming, setStreaming] = useState(true);
  const [family, setFamily] = useState<ModelFamily>("default");
  const [winIn, setWinIn] = useState<number | null>(null);
  const [winOut, setWinOut] = useState<number | null>(null);
  const [maxToolRounds, setMaxToolRounds] = useState<number | null>(null);
  const [thinking, setThinking] = useState<"default" | ReasoningEffort>("default");
  const [effortDecls, setEffortDecls] = useState<ReasoningEffortsMap>({});
  const [temperature, setTemperature] = useState<number | null>(null);
  const [topP, setTopP] = useState<number | null>(null);
  const [topK, setTopK] = useState<number | null>(null);
  const [priceText, setPriceText] = useState("");
  // ── ⑤ 启用 ──
  const [enabled, setEnabled] = useState(true);

  const resetFromProps = () => {
    if (!record) return;
    setDisplayName(record.displayName);
    setKind(record.kind);
    setProtocolSel(record.protocol ?? "");
    setBaseUrlInput(record.baseUrl ?? "");
    setClearBaseUrl(false);
    setApiKeyInput("");
    const caps = (record.capabilities ?? {}) as ModelCapsDTO;
    setTools(caps.tools ?? true);
    setVision(caps.vision ?? false);
    setPdf(caps.pdf ?? false);
    setParallelToolCalls(caps.parallel_tool_calls ?? true);
    setStreaming(caps.streaming ?? true);
    setFamily((caps.family as ModelFamily) ?? "default");
    setWinIn(caps.context_window_input ?? null);
    setWinOut(caps.context_window_output ?? null);
    setMaxToolRounds(caps.max_tool_rounds ?? null);
    setThinking(caps.reasoning_effort ?? "default");
    setEffortDecls(caps.reasoning_efforts ?? {});
    setTemperature(caps.sampling?.temperature ?? null);
    setTopP(caps.sampling?.top_p ?? null);
    setTopK(caps.sampling?.top_k ?? null);
    const prices = record.entry.prices ?? [];
    setPriceText(prices[0]?.price_text ?? "");
    setEnabled(record.enabled);
  };

  useEffect(() => {
    if (isOpen) resetFromProps();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen, record]);

  if (!record) return null;

  const chatOnly = kind === "chat";
  const rowBaseUrl = record.effective?.base_url ?? "";
  const rowProtocol = providerProtocol ?? record.effective?.protocol ?? "openai";
  const firstPriceText = (record.entry.prices ?? [])[0]?.price_text ?? "";

  const buildCaps = (): ModelCapsDTO => {
    // 以现有 caps 为底（保留 reasoning 等未在 UI 暴露的字段），UI 字段覆盖其上。
    const caps: ModelCapsDTO = { ...(record.capabilities ?? {}) };
    caps.tools = chatOnly ? tools : false;
    caps.vision = chatOnly ? vision : false;
    caps.pdf = chatOnly ? pdf : false;
    caps.parallel_tool_calls = chatOnly ? parallelToolCalls : false;
    caps.streaming = chatOnly ? streaming : false;
    caps.context_window_input = winIn;
    caps.context_window_output = winOut;
    caps.max_tool_rounds = chatOnly ? maxToolRounds : null;
    caps.reasoning_effort = chatOnly && thinking !== "default" ? thinking : null;
    caps.reasoning_efforts = chatOnly && Object.keys(effortDecls).length > 0 ? effortDecls : null;
    const sampling: SamplingPatch = {};
    if (temperature !== null) sampling.temperature = temperature;
    if (topP !== null) sampling.top_p = topP;
    if (topK !== null) sampling.top_k = topK;
    caps.sampling = chatOnly && Object.keys(sampling).length > 0 ? sampling : { temperature: null, top_p: null, top_k: null };
    caps.family = family === "default" ? null : family;
    return caps;
  };

  /** 白名单 diff：只提交用户改动的字段。 */
  const handleSave = () => {
    const patch: PatchModelBody = {};
    if (displayName !== record.displayName) patch.display_name = displayName;
    if (kind !== record.kind) patch.kind = kind;
    // 协议：原覆盖 + 选继承 → null（清除）；选具体值且与原值不同 → 覆盖。
    if (record.protocol != null && protocolSel === "") patch.protocol = null;
    else if (protocolSel !== "" && protocolSel !== record.protocol) patch.protocol = protocolSel;
    // 地址：显式清除 / 输入覆盖。
    if (clearBaseUrl) patch.base_url = null;
    else if (baseUrlInput !== (record.baseUrl ?? "")) patch.base_url = baseUrlInput.trim() === "" ? null : baseUrlInput.trim();
    if (apiKeyInput.trim()) patch.api_key = apiKeyInput.trim();
    const caps = buildCaps();
    if (JSON.stringify(caps) !== JSON.stringify(record.capabilities ?? {})) patch.capabilities = caps;
    if (priceText !== firstPriceText && (record.entry.prices ?? []).length > 0) {
      const prices: ModelPrice[] = (record.entry.prices ?? []).map((p, i) => (i === 0 ? { ...p, price_text: priceText } : p));
      patch.prices = prices;
    }
    if (enabled !== record.enabled) patch.enabled = enabled;
    onSave(patch);
  };

  const capsChanged = (() => {
    const caps = buildCaps();
    return JSON.stringify(caps) !== JSON.stringify(record.capabilities ?? {});
  })();
  const hasChanges =
    displayName !== record.displayName ||
    kind !== record.kind ||
    (record.protocol != null && protocolSel === "") ||
    (protocolSel !== "" && protocolSel !== record.protocol) ||
    clearBaseUrl ||
    baseUrlInput !== (record.baseUrl ?? "") ||
    apiKeyInput.trim() !== "" ||
    capsChanged ||
    priceText !== firstPriceText ||
    enabled !== record.enabled;

  return (
    <Modal isOpen={isOpen} onClose={onClose} title={`编辑模型 · ${record.displayName || record.modelId}`} size="lg" hideFooter>
      <div className="space-y-5">
        {/* ① 基本信息 */}
        <div className="space-y-3">
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className={labelCls}>服务商</label>
              <input value={record.providerName} readOnly disabled className={`${inputCls} opacity-60`} />
            </div>
            <div>
              <label className={labelCls}>Model ID（路由键）</label>
              <input value={record.modelId} readOnly disabled className={`${inputCls} font-mono opacity-60`} />
            </div>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className={labelCls}>展示名称</label>
              <input value={displayName} onChange={(e) => setDisplayName(e.target.value)} placeholder="如 'Qwen3.5 122B 主模型'" maxLength={64} className={inputCls} />
            </div>
            <div>
              <label className={labelCls}>模型类型</label>
              <select value={kind} onChange={(e) => setKind(e.target.value as ModelKind)} className={inputCls}>
                {KIND_OPTIONS.map(([v, l]) => (
                  <option key={v} value={v}>{l}</option>
                ))}
              </select>
            </div>
          </div>
          {(record.taskAbilities?.length ?? 0) > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 rounded-md border border-dashed border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2">
              {record.taskAbilities!.map((t) => (
                <span key={t} className="rounded border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-2 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)]">
                  {TASK_TYPE_LABEL[t] || t}
                </span>
              ))}
              <span className="ml-auto text-11 text-[var(--color-text-tertiary)]">创作任务能力 · 由能力标签派生，只读</span>
            </div>
          )}
        </div>

        {/* ② 请求配置（继承 or 覆盖） */}
        <div className="space-y-3 surface-inset-row surface-border-default">
          <div className="text-xs font-bold text-[var(--color-text-secondary)]">请求配置</div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className={labelCls}>API 格式</label>
              <select value={protocolSel} onChange={(e) => setProtocolSel(e.target.value)} className={inputCls}>
                <option value="">继承服务商行默认（{rowProtocol}）</option>
                {PROTOCOL_OPTIONS.map((p) => (
                  <option key={p} value={p}>覆盖为 {p}</option>
                ))}
              </select>
            </div>
            <div>
              <label className={labelCls}>请求地址</label>
              <div className="flex gap-1.5">
                <input
                  value={clearBaseUrl ? "" : baseUrlInput}
                  onChange={(e) => { setBaseUrlInput(e.target.value); setClearBaseUrl(false); }}
                  placeholder={`留空继承 ${rowBaseUrl || "（行未设置）"}`}
                  className={`${inputCls} min-w-0 flex-1`}
                />
                {record.baseUrl != null && !clearBaseUrl && (
                  <Tooltip content="清除覆盖，回继承服务商行" side="top">
                    <button type="button" aria-label="清除覆盖，回继承服务商行" onClick={() => { setClearBaseUrl(true); setBaseUrlInput(""); }}
                      className="shrink-0 rounded-md border border-[var(--color-border-default)] px-2 text-11 font-semibold text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]">
                      清除
                    </button>
                  </Tooltip>
                )}
              </div>
            </div>
          </div>
          <div>
            <label className={labelCls}>重写 API 密钥（留空 = 不改）</label>
            <div className="flex items-center gap-2">
              <input type="password" value={apiKeyInput} onChange={(e) => setApiKeyInput(e.target.value)} placeholder="sk-..." autoComplete="off" className={`${inputCls} min-w-0 flex-1`} />
              <Tooltip content="当前掩码" side="top">
                <span className="shrink-0 font-mono text-11 text-[var(--color-text-tertiary)]">
                  当前：{record.apiKeyMasked || "未配置"}
                </span>
              </Tooltip>
            </div>
          </div>
        </div>

        {/* ③ 能力与上下文 */}
        <div className="grid grid-cols-2 gap-2 surface-inset-row surface-border-default text-xs">
          <div className="col-span-2 text-xs font-bold text-[var(--color-text-secondary)]">能力与上下文</div>
          <div>
            <div className="mb-1 flex items-center justify-between">
              <span className="font-semibold text-[var(--color-text-secondary)]">输入窗口</span>
              <span className="flex gap-1">
                {INPUT_PRESETS.map((p) => (
                  <button key={p} type="button" onClick={() => setWinIn(presetToTokens(p))}
                    className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">
                    {p}
                  </button>
                ))}
              </span>
            </div>
            <input type="number" value={winIn ?? ""} onChange={(e) => setWinIn(e.target.value === "" ? null : Number(e.target.value))} placeholder="留空默认" className={inputCls} />
          </div>
          <div>
            <div className="mb-1 flex items-center justify-between">
              <span className="font-semibold text-[var(--color-text-secondary)]">输出窗口</span>
              <span className="flex gap-1">
                {OUTPUT_PRESETS.map((p) => (
                  <button key={p} type="button" onClick={() => setWinOut(presetToTokens(p))}
                    className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">
                    {p}
                  </button>
                ))}
              </span>
            </div>
            <input type="number" value={winOut ?? ""} onChange={(e) => setWinOut(e.target.value === "" ? null : Number(e.target.value))} placeholder="留空默认" className={inputCls} />
          </div>
          <div>
            <label className="mb-1 block font-semibold text-[var(--color-text-secondary)]">工具调用轮数</label>
            <input type="number" min={1} value={maxToolRounds ?? ""} onChange={(e) => setMaxToolRounds(e.target.value === "" ? null : Number(e.target.value))} placeholder="默认 500" disabled={!chatOnly} className={`${inputCls} disabled:opacity-40`} />
          </div>
          <div>
            <label className="mb-1 block font-semibold text-[var(--color-text-secondary)]">模型系列</label>
            <select value={family} onChange={(e) => setFamily(e.target.value as ModelFamily)} className={inputCls}>
              {FAMILY_OPTIONS.map(([v, l]) => (
                <option key={v} value={v}>{l}</option>
              ))}
            </select>
          </div>
          {chatOnly ? (
            <div className="col-span-2 grid grid-cols-4 gap-2">
              <label className="flex cursor-pointer items-center gap-1.5 text-[var(--color-text-secondary)]">
                <input type="checkbox" checked={tools} onChange={(e) => setTools(e.target.checked)} className="h-3.5 w-3.5 accent-[var(--color-accent)]" /> 工具调用
              </label>
              <label className="flex cursor-pointer items-center gap-1.5 text-[var(--color-text-secondary)]">
                <input type="checkbox" checked={parallelToolCalls} onChange={(e) => setParallelToolCalls(e.target.checked)} className="h-3.5 w-3.5 accent-[var(--color-accent)]" /> 并行工具
              </label>
              <label className="flex cursor-pointer items-center gap-1.5 text-[var(--color-text-secondary)]">
                <input type="checkbox" checked={streaming} onChange={(e) => setStreaming(e.target.checked)} className="h-3.5 w-3.5 accent-[var(--color-accent)]" /> 流式输出
              </label>
              <label className="flex cursor-pointer items-center gap-1.5 text-[var(--color-text-secondary)]">
                <input type="checkbox" checked={pdf} onChange={(e) => setPdf(e.target.checked)} className="h-3.5 w-3.5 accent-[var(--color-accent)]" /> PDF 输入
              </label>
              <label className="col-span-4 flex cursor-pointer items-center gap-1.5 text-[var(--color-text-secondary)]">
                <input type="checkbox" checked={vision} onChange={(e) => setVision(e.target.checked)} className="h-3.5 w-3.5 accent-[var(--color-accent)]" /> 支持图片输入（视觉）
              </label>
            </div>
          ) : (
            <div className="col-span-2 text-11 text-[var(--color-text-tertiary)]">
              当前类型「{KIND_OPTIONS.find(([k]) => k === kind)?.[1]}」：基础能力由模型平台决定。
            </div>
          )}
        </div>

        {/* ④ 价格与采样 */}
        <div className="grid grid-cols-2 gap-3 surface-inset-row surface-border-default">
          <div>
            <label className={labelCls}>价格说明（第一档）</label>
            <input value={priceText} onChange={(e) => setPriceText(e.target.value)} placeholder="如 ¥0.02/千 tokens" disabled={(record.entry.prices ?? []).length === 0} className={`${inputCls} disabled:opacity-40`} />
            {(record.entry.prices ?? []).length === 0 && (
              <span className="mt-1 block text-11 text-[var(--color-text-tertiary)]">未配置价格档位（同步目录后自动填充）</span>
            )}
          </div>
          {chatOnly && (
            <>
              <div>
                <label className={labelCls}>思考强度</label>
                <select value={thinking} onChange={(e) => setThinking(e.target.value as "default" | ReasoningEffort)} className={inputCls}>
                  <option value="default">跟随默认</option>
                  <option value="off">off</option>
                  <option value="low">low</option>
                  <option value="medium">medium</option>
                  <option value="high">high</option>
                  <option value="xhigh">xhigh</option>
                  <option value="max">max</option>
                </select>
              </div>
              <div>
                <label className={labelCls}>Temperature</label>
                <input type="number" min={0} max={2} step="0.01" value={temperature ?? ""} onChange={(e) => setTemperature(e.target.value === "" ? null : Number(e.target.value))} placeholder="留空=最佳配置" className={inputCls} />
              </div>
              <div>
                <label className={labelCls}>Top P</label>
                <input type="number" min={0} max={1} step="0.01" value={topP ?? ""} onChange={(e) => setTopP(e.target.value === "" ? null : Number(e.target.value))} placeholder="留空=最佳配置" className={inputCls} />
              </div>
              <div>
                <label className={labelCls}>Top K</label>
                <input type="number" min={1} max={100} step="1" value={topK ?? ""} onChange={(e) => setTopK(e.target.value === "" ? null : Number(e.target.value))} placeholder="留空=最佳配置" className={inputCls} />
              </div>
            </>
          )}
        </div>

        {/* ⑤ 启用开关 */}
        <label className="flex cursor-pointer items-center gap-2.5 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5">
          <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} className="h-4 w-4 accent-[var(--color-accent)]" />
          <span className="text-sm font-semibold text-[var(--color-text-primary)]">启用该模型</span>
          <span className="text-11 text-[var(--color-text-tertiary)]">禁用后不出现在对话 / 创作的模型选择器中（路由仍可寻址）</span>
        </label>

        {/* Footer：重置 + 保存 */}
        <div className="space-y-3 border-t border-[var(--color-border-subtle)] pt-4">
          <div className="flex items-center justify-between gap-2">
            <button
              type="button"
              onClick={resetFromProps}
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
            >
              <RotateCcw size={13} /> 重置
            </button>
            <div className="flex items-center gap-2">
              <span className="text-11 text-[var(--color-text-tertiary)]"><X className="mr-1 inline-block" size={12} />只提交改动字段</span>
              <button type="button" onClick={onClose}
                className="rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">
                取消
              </button>
              <button type="button" onClick={handleSave} disabled={!hasChanges}
                className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                <Save size={13} /> 保存模型
              </button>
            </div>
          </div>
        </div>
      </div>
    </Modal>
  );
}
