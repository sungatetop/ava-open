// 编排画布节点（全类型通用基座）。
// 结构：头部（图标 + 标题 + 状态徽标）→ 端口区（左入右出 Handle，含名称）→
// 结果/错误预览。Agent 节点运行中展示流式文本预览（尾部自动滚动）+ 最新工具调用。
// Run To Here / 删除按钮 hover 显示。
// 端口元数据经 orchestrationStore.nodeMetadata（后端权威源）按类型查询。

import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Handle, Position, useReactFlow, useStore, type NodeProps } from "reactflow";
import { ChevronDown, ChevronUp, Play, Wrench } from "lucide-react";
import type {
  FlowNodeData,
  NodeMetadata,
  NodeToolTrace,
  Port,
} from "../../../types/orchestration";
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import { fmtDuration } from "../../../utils/duration";
import { filesApi } from "../../../api/files";
import { MediaViewer } from "../../common/MediaViewer";
import { Tooltip } from "../../common/Tooltip";
import { NODE_REGISTRY } from "./registry";
import { InlineConfig } from "./NodeInlineConfig";
import { comfyParamDataType, useComfyWorkflowParams } from "./useComfyWorkflows";

/** 头部图标 tile 换肤（对齐工具条同源 tone 色）：registry.color（text-[var(--tone-X)]）
 *  提取 tone 名 → 图标主色 + subtle 底。走 inline style 而非 Tailwind 类 —— tone 名
 *  为运行时值，拼接类名无法被 Tailwind v4 扫描器提取为候选类。 */
function tileStyle(registryColor: string): React.CSSProperties {
  const tone = /--tone-([a-z]+)\]/.exec(registryColor)?.[1];
  return tone
    ? { color: `var(--tone-${tone})`, background: `var(--tone-${tone}-subtle)` }
    : { color: "var(--color-accent)", background: "var(--color-accent-subtle)" };
}

/** 状态 → 边框/徽标色。muted 用于迭代容器子节点：边框降饱和，与容器边框拉开层级。
 *  注意：类名必须写成完整字面量，禁止 `${op}` 拼接 —— Tailwind v4 扫描器无法从
 *  插值 token 提取候选类，缺失的 border-color 规则会让 border 回退 currentColor（黑边）。 */
function statusBorder(status: FlowNodeData["status"], muted = false): string {
  switch (status) {
    case "running":
      return muted
        ? "border-[var(--color-info)]/60 ring-1 ring-[var(--color-info)]/15"
        : "border-[var(--color-info)] ring-2 ring-[var(--color-info)]/25 shadow-[0_0_0_1px_var(--color-info)]";
    case "completed":
      return muted
        ? "border-[var(--color-success)]/60"
        : "border-[var(--color-success)]";
    case "failed":
      return muted
        ? "border-[var(--color-error)]/60 ring-1 ring-[var(--color-error)]/15"
        : "border-[var(--color-error)] ring-1 ring-[var(--color-error)]/30";
    case "awaiting_input":
      return muted
        ? "border-[var(--color-warning)]/60 ring-1 ring-[var(--color-warning)]/15"
        : "border-[var(--color-warning)] ring-2 ring-[var(--color-warning)]/25";
    default:
      return muted
        ? "border-[var(--color-border-default)]/60"
        : "border-[var(--color-border-default)]";
  }
}

function StatusBadge({ status }: { status: FlowNodeData["status"] }) {
  if (!status || status === "pending") return null;
  const map: Record<string, { text: string; cls: string }> = {
    running: {
      text: "运行中",
      cls: "bg-[var(--color-info-subtle)] text-[var(--color-info)]",
    },
    completed: {
      text: "完成",
      cls: "bg-[var(--color-success-subtle)] text-[var(--color-success)]",
    },
    failed: {
      text: "失败",
      cls: "bg-[var(--color-error-subtle)] text-[var(--color-error)]",
    },
    skipped: {
      text: "跳过",
      cls: "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]",
    },
    awaiting_input: {
      text: "等待输入",
      cls: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]",
    },
  };
  const item = map[status];
  if (!item) return null;
  return (
    <span
      className={`shrink-0 rounded-full px-1.5 py-0.5 text-11 font-semibold ${item.cls} ${status === "running" ? "animate-pulse" : ""}`}
    >
      {item.text}
    </span>
  );
}

/** 端口行（左输入 / 右输出复用；hover 展示类型与语义说明）。
 *  variant="error" 用于 fail-branch 错误分支出边端口（错误色）。
 *  行由端口区撑满卡宽（-mx-3 贴齐边框），Handle 经内联 left/right 跨在节点边框上，
 *  文字以 pl/pr-2.5 避让点的内半——避免端点压住端口文字。 */
function PortRow({
  name,
  side,
  required,
  description,
  variant,
  muted,
}: {
  name: string;
  side: "in" | "out";
  required?: boolean;
  description?: string | null;
  variant?: "error";
  /** 高级端口行：更深缩进，与主端口拉开视觉分组。 */
  muted?: boolean;
}) {
  const handleCls =
    side === "in"
      ? "!h-3 !w-3 !border-2 !border-white !bg-[var(--color-info)]"
      : variant === "error"
        ? "!h-3 !w-3 !border-2 !border-white !bg-[var(--color-error)]"
        : "!h-3 !w-3 !border-2 !border-white !bg-[var(--color-accent)]";
  return (
    <Tooltip
      content={description ? `${name}：${description}` : name}
      variant="multiline"
      wrapperClassName="block min-w-0"
    >
      <div
        className={`relative flex h-5 min-w-0 items-center ${side === "in" ? "justify-start" : "justify-end"}`}
      >
        {side === "in" ? (
          <Handle type="target" position={Position.Left} id={name}
            className={`${handleCls} transition-transform hover:scale-125`}
            style={{ left: -6 }} />
        ) : (
          <Handle type="source" position={Position.Right} id={name}
            className={`${handleCls} transition-transform hover:scale-125`}
            style={{ right: -6 }} />
        )}
        {/* min-w-0 + truncate：长端口名（comfy 参数名等不可断行内容）省略号收敛，
            防止左列 min-content 撑破卡宽把对侧端口行推出节点边界；全名经 tooltip 提示 */}
        <span className={`min-w-0 flex-1 truncate text-11 font-semibold tracking-wide ${
            side === "in"
              ? muted ? "pl-4" : "pl-2.5"
              : muted ? "pr-4 text-right" : "pr-2.5 text-right"
          } ${
            required || variant === "error"
              ? "text-[var(--color-text-secondary)]"
              : "text-[var(--color-text-tertiary)]"
          }`}
        >
          {name}
        </span>
      </div>
    </Tooltip>
  );
}

/** 头部元信息合并文案：耗时 + 轮次（如「16.8s · 3 轮」），二者皆无返回空串。 */
function headerMeta(durationMs: number | undefined, round: number): string {
  const bits: string[] = [];
  if (durationMs !== undefined) bits.push(fmtDuration(durationMs));
  if (round > 0) bits.push(`${round} 轮`);
  return bits.join(" · ");
}

/** 生成产物常见扩展名 → MIME（仅覆盖创作供应商典型输出）。 */
function mediaMime(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime",
    mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", flac: "audio/flac", aac: "audio/aac",
  };
  return map[ext] || "application/octet-stream";
}

type MediaKind = "image" | "video" | "audio";

/** 检测创作生成家族产物键（后端 generation_output 键名契约：`<kind>_path` 主 /
 *  `<kind>_url` 旁路），返回内联预览类别与取值。 */
function detectMedia(result: Record<string, unknown>): { kind: MediaKind; src: string } | null {
  for (const kind of ["image", "video", "audio"] as const) {
    const v = result[`${kind}_path`] ?? result[`${kind}_url`];
    if (typeof v === "string" && v.trim()) return { kind, src: v };
  }
  return null;
}

/** 创作产物内联预览：本地路径经 /v1/files/base64 转 data URL；供应商 URL 直用。
 *  图片点击经 MediaViewer 全屏查看。 */
function CreativeMediaPreview({ src, kind }: { src: string; kind: MediaKind }) {
  const [mediaSrc, setMediaSrc] = useState("");
  const [zoomed, setZoomed] = useState(false);

  useEffect(() => {
    if (/^https?:/i.test(src)) {
      setMediaSrc(src);
      return;
    }
    let cancelled = false;
    filesApi
      .readBase64(src)
      .then((res) => !cancelled && setMediaSrc(`data:${mediaMime(src)};base64,${res.base64}`))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [src]);

  if (!mediaSrc) {
    return (
      <div className="mt-2 rounded-md bg-[var(--color-bg-hover)] px-2 py-3 text-11 text-[var(--color-text-tertiary)]">
        产物加载中…
      </div>
    );
  }
  if (kind === "image") {
    return (
      <div className="mt-2">
        <img
          src={mediaSrc}
          alt="生成图片"
          className="max-h-48 w-full cursor-zoom-in rounded-md border border-[var(--color-border-subtle)] object-contain"
          onClick={() => setZoomed(true)}
        />
        {zoomed && <MediaViewer src={mediaSrc} type="image" fileName={src} onClose={() => setZoomed(false)} />}
      </div>
    );
  }
  if (kind === "video") {
    return (
      <video
        src={mediaSrc}
        controls
        className="mt-2 max-h-48 w-full rounded-md border border-[var(--color-border-subtle)]"
      />
    );
  }
  return <audio src={mediaSrc} controls className="mt-2 w-full" />;
}

/** 图片扩展名嗅探（文件/图片节点预览判定）。 */
const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "bmp"]);

function isImagePath(path: string): boolean {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  return IMAGE_EXTS.has(ext);
}

/** 文件/图片节点预览：配置路径为图片时内联缩略图（点击放大）；悬浮「更换」
 *  经 /v1/uploads 上传本地图片并回填 file_path（可切换图片）。 */
function FileImagePreview({
  path,
  disabled,
  onChange,
}: {
  path: string;
  disabled: boolean;
  onChange: (patch: Record<string, unknown>) => void;
}) {
  const [mediaSrc, setMediaSrc] = useState("");
  const [zoomed, setZoomed] = useState(false);
  const [uploading, setUploading] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (/^https?:/i.test(path)) {
      setMediaSrc(path);
      return;
    }
    let cancelled = false;
    filesApi
      .readBase64(path)
      .then((res) => !cancelled && setMediaSrc(`data:${mediaMime(path)};base64,${res.base64}`))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [path]);

  const handlePick = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = ""; // 允许重复选择同一文件
    if (!file) return;
    setUploading(true);
    filesApi
      .upload(file, file.name, file.type || "application/octet-stream")
      .then((resp) => onChange({ file_path: resp.path }))
      .catch(() => {})
      .finally(() => setUploading(false));
  };

  return (
    <div className="group/preview relative mt-2 nodrag" onClick={(e) => e.stopPropagation()}>
      {mediaSrc ? (
        <img
          src={mediaSrc}
          alt="节点图片"
          className="max-h-40 w-full cursor-zoom-in rounded-md border border-[var(--color-border-subtle)] object-contain"
          onClick={() => setZoomed(true)}
        />
      ) : (
        <div className="rounded-md bg-[var(--color-bg-hover)] px-2 py-3 text-11 text-[var(--color-text-tertiary)]">
          图片加载中…
        </div>
      )}
      {!disabled && (
        <Tooltip content="更换图片（上传本地图并替换节点文件）" wrapperClassName="inline-flex absolute right-1.5 top-1.5">
          <button
            onClick={() => fileRef.current?.click()}
            className="hidden rounded bg-[var(--color-bg-scrim-strong)] px-1.5 py-0.5 text-11 font-semibold text-white group-hover/preview:block hover:bg-[var(--overlay-backdrop-strong)]"
          >
            {uploading ? "上传中…" : "更换"}
          </button>
        </Tooltip>
      )}
      <input ref={fileRef} type="file" accept="image/*" className="hidden" onChange={handlePick} />
      {zoomed && <MediaViewer src={mediaSrc} type="image" fileName={path} onClose={() => setZoomed(false)} />}
    </div>
  );
}

/** 结果摘要：创作产物内联预览 / Agent 文本截断 / 其他 JSON 截断。 */
function ResultPreview({ result, error }: { result?: unknown; error?: string | null }) {
  if (error) {
    return (
      <Tooltip content={error} variant="multiline" wrapperClassName="block">
        <div
          className="mt-2 max-h-16 overflow-hidden rounded-md bg-[var(--color-error-subtle)] px-2 py-1 text-11 leading-relaxed text-[var(--color-error)]"
        >
          {error}
        </div>
      </Tooltip>
    );
  }
  if (result === undefined || result === null) return null;
  if (typeof result === "object") {
    const media = detectMedia(result as Record<string, unknown>);
    if (media) return <CreativeMediaPreview src={media.src} kind={media.kind} />;
  }
  const text =
    typeof result === "string"
      ? result
      : typeof result === "object" && result !== null && "text" in result
        ? String((result as { text?: unknown }).text ?? "")
        : JSON.stringify(result);
  if (!text) return null;
  return (
    <div className="mt-2 max-h-16 overflow-hidden rounded-md bg-[var(--color-bg-hover)] px-2 py-1 text-11 leading-relaxed text-[var(--color-text-secondary)]">
      {text.length > 160 ? `${text.slice(0, 160)}…` : text}
    </div>
  );
}

/** 工具调用状态文案（started 无结果 / finished 按后端 status 区分成败）。 */
function toolStatusText(trace: NodeToolTrace): { text: string; running: boolean; failed: boolean } {
  if (trace.phase === "started") return { text: "调用中", running: true, failed: false };
  const failed = /err|fail/i.test(trace.status ?? "");
  return { text: failed ? "失败" : "完成", running: false, failed };
}

/** 运行中流式预览：最新工具调用状态 + 尾部自动滚动的流式文本。 */
function StreamPreview({ text, tools }: { text: string; tools: NodeToolTrace[] }) {
  const textRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const el = textRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [text]);

  const shown = text.length > 400 ? `…${text.slice(-400)}` : text;
  const latest = tools[tools.length - 1];
  const latestStatus = latest ? toolStatusText(latest) : null;

  return (
    <div className="mt-2 space-y-1">
      {latest && latestStatus && (
        <div className="flex items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
          <Wrench
            size={10}
            className={`shrink-0 ${
              latestStatus.running
                ? "animate-pulse text-[var(--color-info)]"
                : latestStatus.failed
                  ? "text-[var(--color-error)]"
                  : "text-[var(--color-success)]"
            }`}
          />
          <span className="truncate font-semibold">{latest.tool}</span>
          <span className="shrink-0">· {latestStatus.text}</span>
          {tools.length > 1 && <span className="shrink-0">（{tools.length}）</span>}
        </div>
      )}
      {text && (
        <div
          ref={textRef}
          className="max-h-24 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] px-2 py-1 text-11 leading-relaxed text-[var(--color-text-secondary)]"
        >
          {shown}
        </div>
      )}
    </div>
  );
}

/** 迭代容器节点（对齐 Dify ITERATION 画幅）：尺寸由 ReactFlow node.style 提供，
 *  子节点经 parentNode 悬浮于容器体上方。结构 = 头部（图标 + 标题 + 并行徽标 +
 *  状态 + 已完成轮次）+ 空体；数据口仅 左入 input / 右出 output（挂头部两端，
 *  子节点数据只经迭代节点进出容器）。 */
function IterationContainer({
  id,
  data,
  selected,
}: {
  id: string;
  data: FlowNodeData;
  selected?: boolean;
}) {
  const registry = NODE_REGISTRY.iteration;
  const Icon = registry.icon;
  const metadata = useOrchestrationStore(
    (s) => s.nodeMetadata.iteration,
  ) as NodeMetadata | undefined;
  const round = data.iteration ?? 0;
  const isParallel = !!(data.config as { is_parallel?: boolean } | null | undefined)?.is_parallel;
  const meta = headerMeta(data.status === "completed" ? data.duration_ms : undefined, round);

  return (
    // eslint-disable-next-line ava-style/no-native-title -- ReactFlow 节点根容器需保持单一 DOM 层级供测量，包裹 Tooltip 会改变节点结构
    <div title={metadata?.outputs[0]?.description ?? undefined}
      className={`relative h-full w-full rounded-xl border-2 backdrop-blur-[1px] ${statusBorder(data.status)} ${
        selected
          ? "border-solid bg-[var(--color-bg-settings-soft)]/75"
          : "border-dashed bg-[var(--color-bg-settings-soft)]/50"
      }`}
    >
      {/* 头部 */}
      <div className="flex items-center gap-2 px-3 py-2">
        <div
          className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md"
          style={tileStyle(registry.color)}
        >
          <Icon size={13} />
        </div>
        <div className="min-w-0 flex-1 truncate text-12 font-semibold text-[var(--color-text-primary)]">
          {data.label}
        </div>
        {isParallel && (
          <Tooltip content="并行模式（按 parallel_nums 限流）" wrapperClassName="inline-flex shrink-0">
            <span
              className="rounded-full bg-[var(--color-info-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-info)]"
            >
              并行
            </span>
          </Tooltip>
        )}
        <StatusBadge status={data.status} />
        {meta && (
          <Tooltip
            content={`已完成 ${round} 轮`}
            disabled={round <= 0}
            wrapperClassName="inline-flex shrink-0"
          >
            <span
              className="text-11 font-semibold text-[var(--color-text-tertiary)]"
            >
              {meta}
            </span>
          </Tooltip>
        )}
      </div>
      {/* 端口 Handle（挂头部两端垂直位置；容器体保持空旷供子节点布局） */}
      <Handle
        type="target"
        position={Position.Left}
        id="input"
        className="!h-3 !w-3 !border-2 !border-white !bg-[var(--color-info)]"
        style={{ top: 18 }}
      />
      <Handle
        type="source"
        position={Position.Right}
        id="output"
        className="!h-3 !w-3 !border-2 !border-white !bg-[var(--color-accent)]"
        style={{ top: 18 }}
      />
      {/* 空体占位（选中态线索：内部虚线边框由父级 dashed 边框承担） */}
      <span className="hidden">{id}</span>
    </div>
  );
}

function FlowNodeInner({ id, data, selected, isConnectable }: NodeProps) {
  const nodeData = data as FlowNodeData;
  // v11 无 NodeProps.parentId：从 RF store 取容器从属（子节点才有，顶层为 undefined）。
  const parentNode = useStore((s) => s.nodeInternals.get(id)?.parentNode);
  // 迭代容器走独立渲染分支（大画幅容器，非标准节点卡）。
  if (nodeData.type === "iteration") {
    return <IterationContainer id={id} data={nodeData} selected={selected} />;
  }
  const type = nodeData.type;
  const registry = NODE_REGISTRY[type] ?? NODE_REGISTRY.agent;
  const Icon = registry.icon;
  const metadata = useOrchestrationStore(
    (s) => s.nodeMetadata[type],
  ) as NodeMetadata | undefined;
  const currentSession = useOrchestrationStore((s) => s.currentSession);
  const runToNode = useOrchestrationStore((s) => s.runToNode);
  const graphProgress = useOrchestrationStore((s) => s.graphProgress);
  // 流式缓冲（按 node_id 订阅：仅本节点缓冲变化时重渲染）。
  const stream = useOrchestrationStore((s) => s.nodeStreams[id]);

  const isRunning = graphProgress?.phase === "progress" || currentSession?.status === "running";
  // iteration_start 由迭代执行器按轮注入输出，不独立执行（对齐 Dify iteration-start）；
  // 迭代容器子节点依赖轮次上下文（item/index），不支持脱离容器单独跑到此处。
  const canRunToHere =
    !!currentSession &&
    !isRunning &&
    !parentNode &&
    type !== "start" &&
    type !== "end" &&
    type !== "join" &&
    type !== "iteration_start";
  const iteration = nodeData.iteration ?? 0;

  const handleRunToHere = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (currentSession) void runToNode(currentSession.id, id);
  };

  const config = (nodeData.config ?? {}) as Record<string, unknown>;
  // 文件/图片节点：配置路径为图片时节点卡内联缩略图（悬浮可更换本地图）。
  const fileImagePath =
    (type === "file" || type === "image") &&
    typeof config.file_path === "string" &&
    isImagePath(config.file_path)
      ? (config.file_path as string)
      : undefined;
  // ComfyUI 工作流节点：inputs 按所选工作流参数目录动态生成（workflow 名端口
  // 保留 + 目录参数逐条生成端口，image 槽位每槽一端口）；has_size 时追加
  // width/height 端口。目录不可得（未选工作流/comfy 未启用）回退静态端口。
  const comfyWorkflow =
    type === "comfy_workflow" &&
    typeof config.workflow === "string" &&
    config.workflow !== ""
      ? config.workflow
      : undefined;
  const { params: comfyParams, hasSize: comfyHasSize } = useComfyWorkflowParams(comfyWorkflow);
  const inputs: Port[] = useMemo(() => {
    if (type !== "comfy_workflow" || !comfyParams) return metadata?.inputs ?? [];
    const base = (metadata?.inputs ?? []).filter((p) => p.name === "workflow");
    const dirPorts: Port[] = comfyParams.map((p) => ({
      name: p.name,
      data_type: comfyParamDataType(p.kind),
      required: false,
      description:
        p.kind === "enum" && (p.options ?? []).length > 0
          ? `工作流参数 · ${p.kind}（${(p.options ?? []).join(" / ")}）`
          : `工作流参数 · ${p.kind}`,
      priority: p.kind === "image" || p.kind === "text" ? "primary" : "advanced",
    }));
    if (comfyHasSize) {
      // 目录已含同名 width/height 时去重（避免 React Flow 重复 Handle）。
      const dirNames = new Set(dirPorts.map((p) => p.name));
      if (!dirNames.has("width")) {
        dirPorts.push({
          name: "width",
          data_type: "int",
          required: false,
          description: "latent 宽度（与 height 须同时提供）",
          priority: "advanced",
        });
      }
      if (!dirNames.has("height")) {
        dirPorts.push({
          name: "height",
          data_type: "int",
          required: false,
          description: "latent 高度（与 width 须同时提供）",
          priority: "advanced",
        });
      }
    }
    return [...base, ...dirPorts];
  }, [type, comfyParams, comfyHasSize, metadata]);
  const metaOutputs = metadata?.outputs ?? [];
  // Router 分支端口由 config.branches 动态生成（id 即 sourceHandle）+ ELSE 默认
  // 端口（对齐 Dify if/elif/else 连线）；元数据 outputs 仅保留透传数据口（advanced）。
  const outputs: Port[] =
    type === "router"
      ? [
          ...((Array.isArray(config.branches) ? config.branches : []) as {
            id: string;
            name?: string;
          }[]).map(
            (b): Port => ({
              name: b.id,
              data_type: "string",
              required: true,
              description: b.name || b.id,
              priority: "primary",
            }),
          ),
          {
            name: "ELSE",
            data_type: "string",
            required: true,
            description: "默认分支（全部未命中）",
            priority: "primary",
          },
          ...metaOutputs,
        ]
      : metaOutputs;
  // fail-branch 错误策略（config 顶层字段，对齐 Dify error_strategy）：展示错误出边端口。
  const errorStrategy = (config as { error_strategy?: string } | null | undefined)?.error_strategy;

  // 节点内嵌参数编辑：直接写画布节点 data.config（与属性面板同一数据通道）。
  const setNodes = useReactFlow().setNodes;
  const updateConfig = useCallback(
    (patch: Record<string, unknown>) => {
      setNodes((nds) =>
        nds.map((n) =>
          n.id === id
            ? {
                ...n,
                data: {
                  ...(n.data as FlowNodeData),
                  config: { ...((n.data as FlowNodeData).config ?? {}), ...patch },
                },
              }
            : n,
        ),
      );
    },
    [id, setNodes],
  );

  // 折叠会卸载 advanced Handle；已有连线挂在其上时自动展开，避免旧边锚点丢失。
  const advancedIn = useMemo(
    () => new Set(inputs.filter((p) => p.priority === "advanced").map((p) => p.name)),
    [inputs],
  );
  const advancedOut = useMemo(
    () => new Set(outputs.filter((p) => p.priority === "advanced").map((p) => p.name)),
    [outputs],
  );
  const hasWiredAdvanced = useStore((s) =>
    s.edges.some(
      (e) =>
        (e.target === id && !!e.targetHandle && advancedIn.has(e.targetHandle)) ||
        (e.source === id && !!e.sourceHandle && advancedOut.has(e.sourceHandle)),
    ),
  );
  const [userExpanded, setExpanded] = useState(false);
  const expanded = userExpanded || hasWiredAdvanced;

  // 渐进式披露：primary 平铺 / advanced 折叠（priority 缺失视为 primary，兼容旧元数据）。
  // 展开时分段渲染（主端口段 + 分隔线 + 高级端口段），高级行 muted 缩进。
  const primaryIn = inputs.filter((p) => p.priority !== "advanced");
  const primaryOut = outputs.filter((p) => p.priority !== "advanced");
  const advIn = inputs.filter((p) => p.priority === "advanced");
  const advOut = outputs.filter((p) => p.priority === "advanced");
  // 按钮文案用 advanced 总数（展开态显示「收起」，避免差值归零导致按钮消失）。
  const advancedCount = advancedIn.size + advancedOut.size;

  // 头部元信息（耗时 + 轮次合并）：loop 主节点与迭代容器子节点按 RunState.iterations 显示当前轮次。
  const meta = headerMeta(
    nodeData.status === "completed" ? nodeData.duration_ms : undefined,
    type === "loop" || parentNode ? iteration : 0,
  );

  return (
    <div
      className={`group relative ${type === "agent" ? "w-64" : "w-56"} rounded-xl border-2 bg-[var(--color-bg-settings-card)] px-3 py-2.5 shadow-sm transition-colors ${statusBorder(nodeData.status, !!parentNode)}`}
    >
      {/* hover 操作：Run To Here + 删除（删除由画布统一处理，这里只保留 Run To Here） */}
      {canRunToHere && (
        <Tooltip content="运行至此节点（增量模式）" wrapperClassName="inline-flex absolute -top-2.5 -right-2.5 z-10">
          <button
            onClick={handleRunToHere}
            aria-label="运行至此节点（增量模式）"
            className="hidden rounded-full bg-[var(--color-info)] p-1 text-white shadow group-hover:block hover:opacity-80"
          >
            <Play size={10} fill="currentColor" />
          </button>
        </Tooltip>
      )}

      {/* 头部 */}
      <div className="mb-1.5 flex items-center gap-2">
        <div
          className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md"
          style={tileStyle(registry.color)}
        >
          <Icon size={13} />
        </div>
        <div className="min-w-0 flex-1 truncate text-12 font-semibold text-[var(--color-text-primary)]">
          {nodeData.label}
        </div>
        <StatusBadge status={nodeData.status} />
        {meta && (
          <Tooltip
            content={`第 ${iteration} 轮`}
            disabled={!(type === "loop" || parentNode)}
            wrapperClassName="inline-flex shrink-0"
          >
            <span
              className="text-11 font-semibold text-[var(--color-text-tertiary)]"
            >
              {meta}
            </span>
          </Tooltip>
        )}
      </div>

      {/* 节点内嵌参数编辑（Dify 式：核心配置直接在节点内输入；运行中锁定） */}
      <InlineConfig
        nodeId={id}
        type={type}
        config={config}
        disabled={isRunning}
        onChange={updateConfig}
      />

      {/* 端口区（primary 平铺 / advanced 经「高级端口」折叠，展开时以分隔线 + 缩进分组）
          -mx-3：破出卡片内边距，端口行贴齐边框，Handle 得以跨在边框上 */}
      {(inputs.length > 0 || outputs.length > 0 || errorStrategy === "fail-branch") && (
        <>
          <div className="-mx-3 flex">
            <div className="flex min-w-0 flex-1 flex-col">
              {primaryIn.map((p) => (
                <PortRow
                  key={p.name}
                  name={p.name}
                  side="in"
                  required={p.required}
                  description={p.description}
                />
              ))}
              {expanded && advIn.length > 0 && (
                <div className="mt-0.5 border-t border-[var(--color-border-subtle)]">
                  {advIn.map((p) => (
                    <PortRow
                      key={p.name}
                      name={p.name}
                      side="in"
                      required={p.required}
                      description={p.description}
                      muted
                    />
                  ))}
                </div>
              )}
            </div>
            <div className="flex min-w-0 flex-1 flex-col">
              {primaryOut.map((p) => (
                <PortRow
                  key={p.name}
                  name={p.name}
                  side="out"
                  required={p.required}
                  description={p.description}
                />
              ))}
              {errorStrategy === "fail-branch" && (
                <PortRow
                  name="fail-branch"
                  side="out"
                  variant="error"
                  description="节点失败时走此分支（错误策略）"
                />
              )}
              {expanded && advOut.length > 0 && (
                <div className="mt-0.5 border-t border-[var(--color-border-subtle)]">
                  {advOut.map((p) => (
                    <PortRow
                      key={p.name}
                      name={p.name}
                      side="out"
                      required={p.required}
                      description={p.description}
                      muted
                    />
                  ))}
                </div>
              )}
            </div>
          </div>
          {advancedCount > 0 && (
            <Tooltip content="展开/收起高级端口" wrapperClassName="block w-full">
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  setExpanded((v) => !v);
                }}
                className="mt-1 flex w-full items-center justify-center gap-1 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
              >
                {expanded ? <ChevronUp size={10} /> : <ChevronDown size={10} />}
                <span>{expanded ? "收起高级端口" : `高级端口（${advancedCount}）`}</span>
              </button>
            </Tooltip>
          )}
        </>
      )}

      {/* 运行中流式预览（Agent 节点 delta/工具调用；完成后由 ResultPreview 接管） */}
      {nodeData.status === "running" && stream && (stream.text || stream.tools.length > 0) && (
        <StreamPreview text={stream.text} tools={stream.tools} />
      )}

      {fileImagePath ? (
        <>
          <FileImagePreview path={fileImagePath} disabled={isRunning} onChange={updateConfig} />
          {nodeData.error && (
            <Tooltip content={nodeData.error} variant="multiline" wrapperClassName="block">
              <div
                className="mt-2 max-h-16 overflow-hidden rounded-md bg-[var(--color-error-subtle)] px-2 py-1 text-11 leading-relaxed text-[var(--color-error)]"
              >
                {nodeData.error}
              </div>
            </Tooltip>
          )}
        </>
      ) : (
        <ResultPreview result={nodeData.result} error={nodeData.error} />
      )}
      {/* isConnectable 供 ReactFlow 类型系统使用；Handle 已声明连接性 */}
      <span className="hidden">{isConnectable ? "1" : "0"}</span>
    </div>
  );
}

export const FlowNode = memo(FlowNodeInner);
