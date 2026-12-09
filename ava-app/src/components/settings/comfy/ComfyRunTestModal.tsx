// ComfyUI 工作流「运行测试」模态（设计 §8 P2）：按参数目录生成表单，
// 图片槽位经 FileReader 转 base64 随请求体上传；产物图片经 /v1/files/base64 预览。

import { useRef, useState } from "react";
import { ExternalLink, ImagePlus, Loader2, Play, X } from "lucide-react";
import { comfyApi } from "../../../api/comfy";
import type { ComfyRunResult, ComfyWorkflow, ComfyWorkflowParam } from "../../../api/comfy";
import { filesApi } from "../../../api/files";
import { useSessionArtifactStore } from "../../../store/sessionArtifactStore";
import { useToastStore } from "../../../store/toastStore";
import { Tooltip } from "../../common/Tooltip";

/** 扩展名 → 预览 data URL 的 MIME。 */
function extMime(path: string): string {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  const map: Record<string, string> = {
    png: "image/png",
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    gif: "image/gif",
    webp: "image/webp",
    bmp: "image/bmp",
  };
  return map[ext] ?? "image/png";
}

/** 已选图片槽位文件（base64 载荷）。 */
interface SlotFile {
  data: string;
  filename: string;
}

/** 产物图片预览条目。 */
interface OutputPreview {
  path: string;
  url: string;
}

/** 「运行测试」模态：表单按工作流参数目录动态生成。 */
export function ComfyRunTestModal({
  workflow,
  onClose,
}: {
  workflow: ComfyWorkflow;
  onClose: () => void;
}) {
  const { addToast } = useToastStore();
  const params = workflow.params ?? [];
  const textParams = params.filter((p) => p.kind === "text");
  const namedParams = params.filter((p) =>
    ["int", "float", "bool", "enum"].includes(p.kind),
  );
  const imageSlots = params.filter((p) => p.kind === "image").map((p) => p.name);
  const seedParam = params.find((p) => p.kind === "seed");

  const [prompt, setPrompt] = useState(workflow.has_prompt ? (textParams[0]?.default as string ?? "") : "");
  const [extraTexts, setExtraTexts] = useState<Record<string, string>>(() =>
    Object.fromEntries(textParams.slice(workflow.has_prompt ? 1 : 0).map((p) => [p.name, (p.default as string) ?? ""])),
  );
  const [seed, setSeed] = useState(seedParam ? String(seedParam.default ?? "") : "");
  const [width, setWidth] = useState("");
  const [height, setHeight] = useState("");
  const [named, setNamed] = useState<Record<string, string>>(() =>
    Object.fromEntries(namedParams.map((p) => [p.name, p.default === undefined ? "" : String(p.default)])),
  );
  const [slots, setSlots] = useState<Record<string, SlotFile>>({});
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<ComfyRunResult | null>(null);
  const [previews, setPreviews] = useState<OutputPreview[]>([]);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const activeSlotRef = useRef<string>("");

  const readFile = (slot: string, file: File) => {
    const reader = new FileReader();
    reader.onload = () => {
      const data = String(reader.result ?? "").split(",")[1] ?? "";
      setSlots((s) => ({ ...s, [slot]: { data, filename: file.name } }));
    };
    reader.readAsDataURL(file);
  };

  const pickImage = (slot: string) => {
    activeSlotRef.current = slot;
    fileInputRef.current?.click();
  };

  const handleRun = async () => {
    setRunning(true);
    setResult(null);
    setPreviews([]);
    try {
      const body: Record<string, unknown> = {};
      if (prompt.trim()) body.prompt = prompt.trim();
      if (seed !== "") body.seed = Number(seed);
      if (width !== "" && height !== "") {
        body.width = Number(width);
        body.height = Number(height);
      }
      const images = imageSlots
        .filter((slot) => slots[slot])
        .map((slot) => ({ name: slot, data: slots[slot].data, filename: slots[slot].filename }));
      if (images.length > 0) body.images = images;
      // 具名参数：text（顶层 prompt 之外的）+ int/float/bool/enum；空值跳过。
      const paramEntries = [
        ...Object.entries(extraTexts).filter(([, v]) => v.trim() !== "").map(([name, v]) => ({ name, value: v.trim() })),
        ...namedParams
          .filter((p) => {
            const v = named[p.name];
            if (v === undefined || v === "") return false;
            if (p.kind === "bool") return true; // checkbox 显式 false 也提交
            return true;
          })
          .map((p) => ({ name: p.name, value: p.kind === "int" || p.kind === "float" ? Number(named[p.name]) : p.kind === "bool" ? named[p.name] === "true" : named[p.name] })),
      ];
      if (paramEntries.length > 0) body.params = paramEntries;

      const r = await comfyApi.run(workflow.name, body);
      setResult(r);
      // 图片产物经 files API 预览（允许根已含 artifacts 目录）。
      const imageOutputs = r.outputs.filter((o) => o.kind === "image");
      const loaded = await Promise.all(
        imageOutputs.map(async (o) => {
          try {
            const b64 = await filesApi.readBase64(o.path);
            return { path: o.path, url: `data:${extMime(o.path)};base64,${b64.base64}` };
          } catch {
            return null; // 预览失败不阻塞结果展示
          }
        }),
      );
      setPreviews(loaded.filter((p): p is OutputPreview => p !== null));
    } catch (err) {
      addToast("error", "运行失败", String(err));
      setResult(null);
    } finally {
      setRunning(false);
    }
  };

  const hasForm = workflow.has_prompt || seedParam || workflow.has_size || namedParams.length > 0 || textParams.length > (workflow.has_prompt ? 1 : 0) || imageSlots.length > 0;

  return (
    <div className="fixed inset-0 z-[var(--z-modal-backdrop)] flex items-center justify-center p-4" role="presentation">
      <div className="absolute inset-0 bg-[var(--overlay-backdrop)] theme-transition" onClick={running ? undefined : onClose} aria-hidden="true" />
      <div
        className="relative z-[var(--z-modal)] flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-[var(--radius-panel)] bg-[var(--color-bg-panel)] shadow-[var(--shadow-float)] theme-transition"
        role="dialog"
        aria-modal="true"
      >
        {/* Header */}
        <div className="flex shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-5 py-4">
          <div className="flex min-w-0 items-center gap-2">
            <Play size={16} className="shrink-0 text-[var(--color-accent)]" />
            <Tooltip content={workflow.name} variant="multiline" side="top" wrapperClassName="min-w-0">
              <h3 className="truncate text-15 font-semibold text-[var(--color-text-primary)]">
                运行测试 · {workflow.name}
              </h3>
            </Tooltip>
          </div>
          <button
            onClick={onClose}
            disabled={running}
            aria-label="关闭"
            className="rounded-sm p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)] disabled:opacity-50"
          >
            <X size={18} />
          </button>
        </div>

        {/* Body */}
        <div className="flex-1 space-y-4 overflow-y-auto p-5 custom-scrollbar">
          {!hasForm && (
            <p className="text-xs text-[var(--color-text-tertiary)]">
              该工作流无可配置参数，直接运行。
            </p>
          )}

          {/* 参数区：2 列网格，长文本参数占双列 */}
          <div className="grid grid-cols-2 gap-3">
            {/* 提示词 */}
            {workflow.has_prompt && (
              <div className="col-span-2">
                <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">提示词</label>
                <textarea
                  value={prompt}
                  onChange={(e) => setPrompt(e.target.value)}
                  rows={3}
                  placeholder="描述要生成的内容..."
                  className="w-full resize-none field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                />
              </div>
            )}

            {/* 顶层 prompt 之外的文本参数（如负向提示词） */}
            {Object.entries(extraTexts).map(([name, value]) => (
              <div key={name} className="col-span-2">
                <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">{name}</label>
                <textarea
                  value={value}
                  onChange={(e) => setExtraTexts((s) => ({ ...s, [name]: e.target.value }))}
                  rows={2}
                  className="w-full resize-none field px-3 py-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
                />
              </div>
            ))}

            {/* 种子 + 尺寸 */}
            {(seedParam || workflow.has_seed) && (
              <div>
                <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">种子</label>
                <input
                  type="number"
                  min={0}
                  value={seed}
                  onChange={(e) => setSeed(e.target.value)}
                  placeholder="随机"
                  className="h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                />
              </div>
            )}
            {workflow.has_size && (
              <>
                <div>
                  <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">宽度</label>
                  <input
                    type="number"
                    min={64}
                    step={8}
                    value={width}
                    onChange={(e) => setWidth(e.target.value)}
                    placeholder="512"
                    className="h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">高度</label>
                  <input
                    type="number"
                    min={64}
                    step={8}
                    value={height}
                    onChange={(e) => setHeight(e.target.value)}
                    placeholder="512"
                    className="h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                  />
                </div>
              </>
            )}

          {/* 具名参数 */}
          {namedParams.map((p: ComfyWorkflowParam) => (
            <div key={p.name}>
              <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">
                {p.name}
                <span className="ml-1 opacity-70">({p.kind})</span>
              </label>
              {p.kind === "enum" ? (
                <select
                  value={named[p.name] ?? ""}
                  onChange={(e) => setNamed((s) => ({ ...s, [p.name]: e.target.value }))}
                  className="h-9 w-full field px-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
                >
                  {(p.options ?? []).map((opt) => (
                    <option key={opt} value={opt}>
                      {opt}
                    </option>
                  ))}
                </select>
              ) : p.kind === "bool" ? (
                <select
                  value={named[p.name] ?? ""}
                  onChange={(e) => setNamed((s) => ({ ...s, [p.name]: e.target.value }))}
                  className="h-9 w-full field px-2 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
                >
                  <option value="">默认</option>
                  <option value="true">true</option>
                  <option value="false">false</option>
                </select>
              ) : (
                <input
                  type="number"
                  step={p.kind === "float" ? "any" : 1}
                  min={p.min ?? undefined}
                  max={p.max ?? undefined}
                  value={named[p.name] ?? ""}
                  onChange={(e) => setNamed((s) => ({ ...s, [p.name]: e.target.value }))}
                  className="h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)]"
                />
              )}
            </div>
          ))}

          {/* 图片槽位 */}
          {imageSlots.map((slot) => (
            <div key={slot}>
              <label className="mb-1 block text-xs text-[var(--color-text-tertiary)]">
                图片输入 · {slot}
              </label>
              {slots[slot] ? (
                <div className="flex items-center gap-3 rounded-md border border-[var(--color-border-subtle)] p-2">
                  <img
                    src={`data:image/*;base64,${slots[slot].data}`}
                    alt={slot}
                    className="h-14 w-14 rounded object-cover"
                  />
                  <Tooltip content={slots[slot].filename} variant="multiline" side="top" wrapperClassName="min-w-0 flex-1">
                    <span className="truncate text-xs text-[var(--color-text-secondary)]">
                      {slots[slot].filename}
                    </span>
                  </Tooltip>
                  <Tooltip content="移除" side="top">
                    <button
                      onClick={() => setSlots((s) => ({ ...s, [slot]: undefined as unknown as SlotFile }))}
                      aria-label="移除"
                      className="rounded p-1 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-error)]"
                    >
                      <X size={14} />
                    </button>
                  </Tooltip>
                </div>
              ) : (
                <button
                  onClick={() => pickImage(slot)}
                  className="flex w-full items-center justify-center gap-1.5 dropzone py-3 text-xs text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-secondary)]"
                >
                  <ImagePlus size={14} />
                  选择图片
                </button>
              )}
            </div>
          ))}
          <input
            ref={fileInputRef}
            type="file"
            accept="image/png,image/jpeg,image/gif,image/webp,image/bmp"
            className="hidden"
            onChange={(e) => {
              const file = e.target.files?.[0];
              if (file && activeSlotRef.current) readFile(activeSlotRef.current, file);
              e.target.value = "";
            }}
          />
          </div>

          {/* 结果区 */}
          {running && (
            <div className="flex items-center gap-2 rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2 text-xs text-[var(--color-text-secondary)]">
              <Loader2 size={14} className="animate-spin" />
              运行中，长任务可能需要数分钟...
            </div>
          )}
          {result && (
            <div className="space-y-2">
              <div className="flex items-center justify-between gap-2">
                <div className="min-w-0 text-xs text-[var(--color-text-tertiary)]">
                  prompt_id: {result.prompt_id} · 产物 {result.outputs.length} 项
                </div>
                {result.outputs.length > 0 && (
                  <button
                    type="button"
                    onClick={() =>
                      useSessionArtifactStore
                        .getState()
                        .openFilePath(
                          (result.outputs.find((o) => o.kind === "image") ?? result.outputs[0])
                            .path,
                        )
                    }
                    className="inline-flex shrink-0 items-center gap-1 text-xs text-[var(--color-accent)] transition-colors hover:text-[var(--color-accent-hover)]"
                  >
                    <ExternalLink size={12} />
                    在文件面板中显示
                  </button>
                )}
              </div>
              {previews.map((p) => (
                <img
                  key={p.path}
                  src={p.url}
                  alt={p.path}
                  className="max-h-72 w-auto max-w-full rounded-md border border-[var(--color-border-subtle)]"
                />
              ))}
              {result.outputs
                .filter((o) => !previews.some((p) => p.path === o.path))
                .map((o) => (
                  <Tooltip key={o.path} content={`在文件面板中打开：${o.path}`} variant="multiline" side="top" wrapperClassName="block w-full">
                    <button
                      type="button"
                      onClick={() => useSessionArtifactStore.getState().openFilePath(o.path)}
                      className="block w-full truncate rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-2 text-left text-xs text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                    >
                      <span className="mr-1.5 text-[var(--color-text-tertiary)]">[{o.kind}]</span>
                      {o.path}
                    </button>
                  </Tooltip>
                ))}
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex shrink-0 items-center justify-end gap-2 border-t border-[var(--color-border-subtle)] px-5 py-3">
          <button
            onClick={onClose}
            disabled={running}
            className="rounded-sm border border-[var(--color-border-default)] px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
          >
            关闭
          </button>
          <button
            onClick={handleRun}
            disabled={running}
            className="inline-flex items-center gap-1.5 rounded-sm bg-[var(--color-accent)] px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
          >
            {running ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />}
            {result ? "再次运行" : "运行"}
          </button>
        </div>
      </div>
    </div>
  );
}
