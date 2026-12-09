// 创作生成家族节点内嵌表单（文生图/图生视频/TTS/文本处理等 12 节点共用）。
// 按任务域渲染字段子集：图像（宽高/宽高比）/ 视频·音乐（时长/宽高比）/
// TTS（音色）/ 文本处理（操作类型 + 编排 LLM 模型）；供应商与生成模型下拉
// 按 task_abilities 过滤（对齐创作画布 nodeModelFilter 语义）。
// 供应商/模型/任务默认配置留空时，后端按任务类型默认配置解析。
// 节点内嵌（CreativeInlineConfig）默认折叠为摘要行（对齐 Agent 节点摘要），
// 点击展开全量表单；字段区（CreativeConfigFields）供右侧属性面板复用。

import { useState } from "react";
import { ChevronUp, Settings2 } from "lucide-react";
import type { CreativeTaskType } from "../../../api/creative";
import { useNodeOptions } from "./useNodeOptions";
import { useCreativeOptions } from "./useCreativeOptions";
import { Block, controlCls, labelCls } from "./NodeInlineConfig";
import { Tooltip } from "../../common/Tooltip";

interface CreativeInlineConfigProps {
  /** 创作任务类型（与编排 NodeType 同名，serde snake_case 一致）。 */
  taskType: CreativeTaskType;
  config: Record<string, unknown>;
  disabled: boolean;
  onChange: (patch: Record<string, unknown>) => void;
}

/** 图像族任务（宽高/宽高比）。 */
const IMAGE_TASKS: readonly CreativeTaskType[] = ["text_to_image", "text_image_to_image", "image_edit"];
/** 视频/参考图/编辑族任务（宽高比/时长）。 */
const VIDEO_TASKS: readonly CreativeTaskType[] = [
  "text_to_video",
  "text_image_to_video",
  "reference_to_video",
  "video_edit",
];
/** 无提示词端口任务。 */
const NO_PROMPT_TASKS: readonly CreativeTaskType[] = ["voice_clone", "speech_to_text"];

/** 文本处理操作选项（文案对齐后端 text_process_instruction）。 */
const TEXT_OPERATIONS: { value: string; label: string }[] = [
  { value: "", label: "摘要（默认）" },
  { value: "summarize", label: "摘要" },
  { value: "translate", label: "翻译为中文" },
  { value: "rewrite", label: "重写" },
  { value: "expand", label: "扩写" },
  { value: "compress", label: "压缩" },
  { value: "format", label: "格式化排版" },
];

/** 字段区（无折叠容器）：节点内嵌展开态与右侧属性面板共用。 */
export function CreativeConfigFields({ taskType, config, disabled, onChange }: CreativeInlineConfigProps) {
  const { providers, modelsByProvider, defaults } = useCreativeOptions();
  // text_process 走编排 LLM 通道：模型列表用对话模型（对齐 LLM 节点）。
  const { models: chatModels } = useNodeOptions(false, taskType === "text_process");

  const str = (key: string): string => {
    const v = config[key];
    return typeof v === "string" ? v : "";
  };
  const num = (key: string): string => {
    const v = config[key];
    return typeof v === "number" ? String(v) : "";
  };
  const setNum = (key: string, raw: string) =>
    onChange({ [key]: raw === "" ? undefined : Number(raw) });

  const isImage = IMAGE_TASKS.includes(taskType);
  const isVideo = VIDEO_TASKS.includes(taskType);
  const isMusic = taskType === "music_generation";
  const isTts = taskType === "text_to_speech";
  const isTextProcess = taskType === "text_process";
  const hasPrompt = !NO_PROMPT_TASKS.includes(taskType);

  const selectedProvider = str("provider");
  // 按任务能力过滤模型：选中供应商取该供应商，未选中取全部供应商合集。
  // 生成族下拉用 ModelEntry（name/model_id）；text_process 单独用对话模型列表。
  const pool = selectedProvider
    ? (modelsByProvider[selectedProvider] ?? [])
    : Object.values(modelsByProvider).flat();
  const modelOptions = pool.filter((m) => m.task_abilities?.includes(taskType));
  // 供应商下拉仅显示具备该任务能力模型的供应商（对齐创作画布）。
  const providerOptions = isTextProcess
    ? providers
    : providers.filter((p) => (modelsByProvider[p.id] ?? []).some((m) => m.task_abilities?.includes(taskType)));
  // 任务类型默认配置提示（后端四级解析的第二级）。
  const defaultEntry = defaults[taskType];

  return (
    <>
      {isTextProcess ? (
        <>
          <Row label="待处理文本">
            <textarea
              value={str("prompt")}
              onChange={(e) => onChange({ prompt: e.target.value })}
              rows={3}
              placeholder="输入待处理文本，或从上游连线…"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
          <Row label="操作">
            <select
              value={str("operation")}
              onChange={(e) => onChange({ operation: e.target.value || undefined })}
              disabled={disabled}
              className={controlCls}
            >
              {TEXT_OPERATIONS.map((op) => (
                <option key={op.value} value={op.value}>
                  {op.label}
                </option>
              ))}
            </select>
          </Row>
          <Row label="模型">
            <select
              value={str("model")}
              onChange={(e) => onChange({ model: e.target.value || undefined })}
              disabled={disabled}
              className={controlCls}
            >
              <option value="">默认模型</option>
              {chatModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.displayName}
                </option>
              ))}
            </select>
          </Row>
        </>
      ) : (
        <>
          {hasPrompt && (
            <Row label={taskType === "speech_to_text" ? "音频" : "提示词"}>
              <textarea
                value={str("prompt")}
                onChange={(e) => onChange({ prompt: e.target.value })}
                rows={3}
                placeholder={
                  taskType === "music_generation"
                    ? "描述音乐风格、情绪、乐器…"
                    : "输入提示词模板，或从上游连线…"
                }
                disabled={disabled}
                className={`${controlCls} resize-y leading-relaxed`}
              />
            </Row>
          )}
          <Row label="供应商">
            <select
              value={selectedProvider}
              onChange={(e) => onChange({ provider: e.target.value || undefined })}
              disabled={disabled}
              className={controlCls}
            >
              <option value="">
                {defaultEntry?.provider ? `任务默认（${defaultEntry.provider}）` : "任务默认"}
              </option>
              {providerOptions.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name || p.id}
                </option>
              ))}
            </select>
          </Row>
          <Row label="模型">
            <select
              value={str("model")}
              onChange={(e) => onChange({ model: e.target.value || undefined })}
              disabled={disabled}
              className={controlCls}
            >
              <option value="">
                {defaultEntry?.model ? `任务默认（${defaultEntry.model}）` : "任务默认"}
              </option>
              {modelOptions.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.name || m.model_id}
                </option>
              ))}
            </select>
          </Row>
          {(isImage || isVideo) && (
            <Row label="宽高比 / 分辨率">
              <input
                value={str("aspect_ratio")}
                onChange={(e) => onChange({ aspect_ratio: e.target.value || undefined })}
                placeholder="1:1 / 16:9 / 720P…"
                disabled={disabled}
                className={controlCls}
              />
            </Row>
          )}
          {isImage && (
            <div className="flex gap-1.5">
              <Row label="宽（px）">
                <input
                  type="number"
                  min={1}
                  value={num("width")}
                  onChange={(e) => setNum("width", e.target.value)}
                  disabled={disabled}
                  className={controlCls}
                />
              </Row>
              <Row label="高（px）">
                <input
                  type="number"
                  min={1}
                  value={num("height")}
                  onChange={(e) => setNum("height", e.target.value)}
                  disabled={disabled}
                  className={controlCls}
                />
              </Row>
            </div>
          )}
          {(isVideo || isMusic) && (
            <Row label="时长（秒）">
              <input
                type="number"
                min={1}
                value={num("duration")}
                onChange={(e) => setNum("duration", e.target.value)}
                disabled={disabled}
                className={controlCls}
              />
            </Row>
          )}
          {isTts && (
            <Row label="音色">
              <input
                value={str("voice")}
                onChange={(e) => onChange({ voice: e.target.value || undefined })}
                placeholder="如 longxiaochun（留空 = 供应商默认）"
                disabled={disabled}
                className={controlCls}
              />
            </Row>
          )}
        </>
      )}
    </>
  );
}

/** 节点内嵌参数区：默认折叠为摘要行（对齐 Agent 节点摘要），点击展开全量编辑。 */
export function CreativeInlineConfig(props: CreativeInlineConfigProps) {
  const { taskType, config } = props;
  const [expanded, setExpanded] = useState(false);
  const { providers, modelsByProvider, defaults } = useCreativeOptions();
  const { models: chatModels } = useNodeOptions(false, taskType === "text_process");

  const str = (key: string): string => {
    const v = config[key];
    return typeof v === "string" ? v : "";
  };
  const num = (key: string): string => {
    const v = config[key];
    return typeof v === "number" ? String(v) : "";
  };

  const isImage = IMAGE_TASKS.includes(taskType);
  const isVideo = VIDEO_TASKS.includes(taskType);
  const isMusic = taskType === "music_generation";
  const isTts = taskType === "text_to_speech";
  const isTextProcess = taskType === "text_process";

  const selectedProvider = str("provider");
  const pool = selectedProvider
    ? (modelsByProvider[selectedProvider] ?? [])
    : Object.values(modelsByProvider).flat();
  const modelOptions = pool.filter((m) => m.task_abilities?.includes(taskType));
  const providerOptions = isTextProcess
    ? providers
    : providers.filter((p) => (modelsByProvider[p.id] ?? []).some((m) => m.task_abilities?.includes(taskType)));
  const defaultEntry = defaults[taskType];

  // 摘要行：「供应商 · 模型 · 参数」+ 提示词首行省略（空态兜底任务默认）。
  const bits: string[] = [];
  if (isTextProcess) {
    const op = TEXT_OPERATIONS.find((o) => o.value === str("operation"));
    bits.push(op && op.value ? op.label : "摘要");
    const mid = str("model");
    const m = chatModels.find((cm) => cm.id === mid);
    bits.push(mid ? (m ? m.displayName : mid) : "默认模型");
  } else {
    const pv = providerOptions.find((p) => p.id === selectedProvider);
    const mid = str("model");
    const m = modelOptions.find((mo) => mo.id === mid);
    bits.push(
      selectedProvider
        ? (pv ? pv.name || pv.id : selectedProvider)
        : defaultEntry?.provider
          ? `默认 ${defaultEntry.provider}`
          : "任务默认",
    );
    bits.push(
      mid ? (m ? m.name || m.model_id : mid) : defaultEntry?.model ? `默认 ${defaultEntry.model}` : "任务默认",
    );
  }
  const aspect = str("aspect_ratio");
  if ((isImage || isVideo) && aspect) bits.push(aspect);
  const w = num("width");
  const h = num("height");
  if (isImage && w && h) bits.push(`${w}×${h}`);
  const dur = num("duration");
  if ((isVideo || isMusic) && dur) bits.push(`${dur}s`);
  if (isTts && str("voice")) bits.push(str("voice"));
  const promptFirst = str("prompt").split("\n")[0] ?? "";

  if (!expanded) {
    return (
      <Tooltip content="点击展开编辑" wrapperClassName="block">
        <div
          className="nodrag nopan flex cursor-pointer items-center gap-1 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)]/50 px-2 py-1.5 transition-colors hover:bg-[var(--color-bg-hover)]"
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            setExpanded(true);
          }}
          onDoubleClick={(e) => e.stopPropagation()}
        >
          <div className="min-w-0 flex-1">
            <div className="truncate text-11 font-semibold text-[var(--color-text-secondary)]">
              {bits.join(" · ")}
            </div>
            {promptFirst && (
              <div className="truncate text-10 text-[var(--color-text-tertiary)]">
                {promptFirst}
              </div>
            )}
          </div>
          <Settings2 className="h-3 w-3 shrink-0 text-[var(--color-text-tertiary)]" />
        </div>
      </Tooltip>
    );
  }

  return (
    <Block>
      <div className="flex justify-end">
        <Tooltip content="收起">
          <button
            className="flex items-center gap-0.5 text-10 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
            onClick={() => setExpanded(false)}
          >
            <ChevronUp className="h-3 w-3" />
            收起
          </button>
        </Tooltip>
      </div>
      <CreativeConfigFields {...props} />
    </Block>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div>
      <label className={labelCls}>{label}</label>
      {children}
    </div>
  );
}
