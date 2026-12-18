import { useMemo, useState } from "react";
import { AlertTriangle, ChevronDown, ChevronUp, Eye, FileDiff, FileText, Folder, Search } from "lucide-react";
import type { Message } from "../../../types/chat";
import { CREATIVE_TOOLS, SCREENSHOT_TOOLS, SHELL_TOOLS } from "../../../constants/toolNames";
import { detectMedia } from "../../../utils/mediaDetect";
import { todoListOf } from "../../../utils/todoDisplay";
import { computeLineDiff } from "../../../utils/unifiedDiff";
import { InlineMediaPreview } from "./InlineMediaPreview";
import { CreativeProgressCard } from "./CreativeProgressCard";
import { ComfyGetResultCard, ComfyListResultCard, ComfyRunResultCard } from "./ComfyResultCard";
import { TodoPanel } from "./TodoPanel";

/** 尝试把字符串解析为 JSON 对象（失败返回 null）。
 *  历史重载的工具结果正文可能拼接了 "[result of X]" 归因标记行，
 *  先剥掉这类行再解析，保证重载后的结构化渲染与流式阶段（tool_end.result 纯 JSON）一致。
 *  历史超限结果可能被双重序列化（外层多包一层 JSON 字符串字面量），逐层解包到对象为止。 */
function parseJsonObject(text: string): Record<string, unknown> | null {
  if (!text) return null;
  const cleaned = text
    .split("\n")
    .filter((line) => !/^\[result of .*\]$/.test(line.trim()))
    .join("\n");
  try {
    let parsed: unknown = JSON.parse(cleaned);
    for (let i = 0; i < 2 && typeof parsed === "string"; i++) {
      parsed = JSON.parse(parsed);
    }
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

/** 从结果中提取列表型数据（搜索结果/文件列表等）。 */
function buildListEntries(data: Record<string, unknown> | null): Array<{ title: string; snippet?: string }> {
  if (!data) return [];
  const listValue =
    data.results || data.matches || data.files || data.items ||
    (Array.isArray(data.data) ? data.data : undefined);
  if (!Array.isArray(listValue)) return [];
  return listValue
    .map((item) => {
      if (typeof item === "string") return { title: item };
      if (item && typeof item === "object") {
        const o = item as Record<string, unknown>;
        const title = String(o.title || o.path || o.file_path || o.name || o.filename || "");
        const snippet = String(o.snippet || o.summary || o.content || o.description || "");
        return { title, snippet };
      }
      return null;
    })
    .filter((x): x is { title: string; snippet?: string } => Boolean(x && x.title));
}

/** 终端预览行数（超出折叠，可展开）。 */
const TERMINAL_PREVIEW_LINES = 20;

/** 判断结果 JSON 是否为 shell 执行结果（command + exit_code/output/timed_out）。 */
function isShellResult(data: Record<string, unknown> | null): boolean {
  if (!data) return false;
  return (
    typeof data.command === "string" &&
    (data.exit_code !== undefined || data.output !== undefined || data.timed_out !== undefined)
  );
}

/** shell 执行结果的终端式渲染：浅灰等宽卡片 + $ 提示符命令行 + 输出行（长输出可展开）。 */
function TerminalResultView({ message, data }: { message: Message; data: Record<string, unknown> | null }) {
  const [expanded, setExpanded] = useState(false);
  const running = message.toolStatus === "running";

  const command =
    typeof data?.command === "string" && data.command
      ? data.command
      : typeof message.toolArgs?.command === "string"
        ? message.toolArgs.command
        : "";
  const output = typeof data?.output === "string" ? data.output : "";
  // 命令描述（模型给出的 description）：作为终端卡片顶部的语义标题，
  // 让展开后的原始命令有可读的上下文。
  const description =
    typeof message.toolArgs?.description === "string" ? message.toolArgs.description.trim() : "";

  const lines = useMemo(
    () => (output ? output.replace(/\r\n/g, "\n").replace(/\n+$/, "").split("\n") : []),
    [output],
  );
  const isLong = lines.length > TERMINAL_PREVIEW_LINES;
  const shown = expanded || !isLong ? lines : lines.slice(0, TERMINAL_PREVIEW_LINES);
  const hiddenCount = lines.length - TERMINAL_PREVIEW_LINES;

  return (
    <div className="overflow-hidden rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-code)] font-mono text-[length:var(--wl-sub-size)] leading-[1.7] text-[var(--color-text-secondary)]">
      {/* 终端主体：命令行 + 输出 */}
      <div
        className={`overflow-auto px-3 py-2.5 [scrollbar-width:thin] ${expanded ? "max-h-[60vh]" : "max-h-[280px]"}`}
      >
        {description && (
          <div className="mb-1 font-sans text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
            {description}
          </div>
        )}
        {command && (
          <div className="whitespace-pre-wrap break-words text-[var(--color-text-primary)]">
            <span className="select-none text-[var(--color-accent)]">$ </span>
            {command}
          </div>
        )}
        {shown.map((line, i) => (
          <div key={i} className="whitespace-pre-wrap break-words">
            {line}
          </div>
        ))}
        {running && (
          <span className="mt-0.5 inline-block h-3.5 w-[7px] animate-pulse bg-[var(--color-text-tertiary)]" />
        )}
        {!running && shown.length === 0 && <span className="opacity-40">(无输出)</span>}
        {isLong && (
          <div
            onClick={() => setExpanded((v) => !v)}
            className="mt-2 flex w-full cursor-pointer items-center justify-center gap-1 rounded border border-dashed border-[var(--color-border-strong)] py-1 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-secondary)]"
          >
            {expanded ? "折叠输出" : `展开剩余 ${hiddenCount} 行输出`}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * 解析真实工具名与结果。
 * deferred 工具经 ExecuteDeferredTool 代理执行时，前端收到的 toolName 为
 * ExecuteDeferredTool，真实工具名与结果藏在结果 JSON 的 tool_name / result 字段中：
 *   { "status": "success", "tool_name": "TextToImage", "result": { ... } }
 * 仅当外层工具名是 ExecuteDeferredTool 时才解包，否则原样返回。
 */
function resolveEffectiveTool(message: Message): {
  effectiveToolName: string;
  effectiveContent: string;
} {
  const toolName = message.toolName || "";
  const content = message.content || "";
  if (toolName !== "ExecuteDeferredTool") {
    return { effectiveToolName: toolName, effectiveContent: content };
  }
  // 运行中 content 无 JSON 时，回退到调用参数 tool_name（tool_started 透传）。
  const argsTool = typeof message.toolArgs?.tool_name === "string" ? message.toolArgs.tool_name : "";
  const data = parseJsonObject(content);
  if (!data) {
    return { effectiveToolName: argsTool || toolName, effectiveContent: content };
  }
  const real = typeof data.tool_name === "string" ? data.tool_name : argsTool || "";
  const result = data.result;
  const resultContent =
    result && typeof result === "object"
      ? JSON.stringify(result)
      : typeof result === "string"
        ? result
        : "";
  return { effectiveToolName: real || toolName, effectiveContent: resultContent || content };
}

/** 编辑类工具 diff 载荷：结构化对象（WriteFile {before, after} / EditFile
 *  {old, new}）归一为 before/after；unified diff 文本（diff/patch/unified_diff
 *  字符串字段）原样透传。两者皆无返回 null。 */
interface FileDiffPayload {
  before: string | null;
  after: string | null;
  unified: string | null;
}

function extractFileDiff(data: Record<string, unknown>): FileDiffPayload | null {
  const raw = data.diff ?? data.patch ?? data.unified_diff;
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    const o = raw as Record<string, unknown>;
    const before = typeof o.before === "string" ? o.before : typeof o.old === "string" ? o.old : null;
    const after = typeof o.after === "string" ? o.after : typeof o.new === "string" ? o.new : null;
    if (before !== null || after !== null) return { before, after, unified: null };
  }
  if (typeof raw === "string" && raw.trim()) return { before: null, after: null, unified: raw };
  return null;
}

/** 编辑类工具（EditFile/WriteFile）结果是否携带 diff——决定步骤行是否内联渲染
 *  「文件变更」卡片。字段口径与 FileDiffCard 一致（结构化对象或 unified 文本）。 */
export function resultHasDiff(content?: string): boolean {
  if (!content) return false;
  const data = parseJsonObject(content);
  return data ? extractFileDiff(data) !== null : false;
}

/** 「文件变更」diff 卡片：结构化 before/after → 行级 diff（增=success 色 / 删=error
 *  色），unified 文本原样渲染。内联常显于编辑类步骤行下（对齐 dsh 行内 diff 卡片），
 *  不依赖展开态，会话切换后随历史回读直接渲染；点击卡片头可展开（默认折叠）。 */
export function FileDiffCard({ content }: { content?: string }) {
  const [expanded, setExpanded] = useState(false);
  const data = parseJsonObject(content || "");
  const payload = data ? extractFileDiff(data) : null;
  if (!payload) return null;

  if (payload.unified) {
    const added = (payload.unified.match(/^\+(?!\+\+)/gm) || []).length;
    const removed = (payload.unified.match(/^-(?!--)/gm) || []).length;
    return (
      <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
        <DiffCardHeader
          added={added}
          removed={removed}
          expanded={expanded}
          onToggle={() => setExpanded((v) => !v)}
        />
        {expanded && (
          <pre className="max-h-64 overflow-auto p-3 font-mono text-[length:var(--wl-sub-size)] leading-relaxed whitespace-pre-wrap break-all text-[var(--color-text-secondary)]">
            {payload.unified}
          </pre>
        )}
      </div>
    );
  }

  const diff = computeLineDiff(payload.before, payload.after);
  return (
    <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
      <DiffCardHeader
        added={diff.added}
        removed={diff.removed}
        expanded={expanded}
        onToggle={() => setExpanded((v) => !v)}
      />
      {expanded && (
      <div className="max-h-64 overflow-auto p-3 font-mono text-[length:var(--wl-sub-size)] leading-relaxed">
        {diff.lines.map((line, i) => (
          <div
            key={i}
            className={`whitespace-pre-wrap break-all ${
              line.kind === "add" ? "text-[var(--color-success)]" : "text-[var(--color-error)]"
            }`}
          >
            {line.kind === "add" ? `+ ${line.text}` : `- ${line.text}`}
          </div>
        ))}
        {diff.truncated && (
          <div className="mt-1 text-[var(--color-text-tertiary)]">
            … 已截断展示前 {diff.lines.length} 行变更
          </div>
        )}
      </div>
      )}
    </div>
  );
}

/** diff 卡片头：FileDiff 图标 + 标题 + 行尾全量增删计数；带 onToggle 时整行可点击
 *  折叠/展开（行尾 chevron 指示当前状态）。 */
function DiffCardHeader({
  added,
  removed,
  expanded,
  onToggle,
}: {
  added: number;
  removed: number;
  expanded?: boolean;
  onToggle?: () => void;
}) {
  return (
    <div
      onClick={onToggle}
      className={`flex items-center gap-1.5 px-3 py-1.5 ${
        expanded ? "border-b border-[var(--color-border-default)]" : ""
      } ${onToggle ? "cursor-pointer select-none transition-colors hover:bg-[var(--color-bg-hover)]" : ""}`}
    >
      <FileDiff size={12} className="text-[var(--color-text-tertiary)]" />
      <span className="text-[length:var(--wl-meta-size)] font-semibold text-[var(--color-text-secondary)]">
        文件变更
      </span>
      <span className="ml-auto flex items-center gap-2 text-[length:var(--wl-meta-size)]">
        <span className="text-[var(--color-success)]">+{added}</span>
        <span className="text-[var(--color-error)]">-{removed}</span>
      </span>
      {onToggle &&
        (expanded ? (
          <ChevronUp size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
        ) : (
          <ChevronDown size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
        ))}
    </div>
  );
}

/** 判断工具类别，返回结构化渲染视图。 */
function renderStructured(message: Message): React.ReactNode {
  const toolName = message.toolName || "";
  const content = message.content || "";

  // 解析真实工具名与结果：deferred 工具经 ExecuteDeferredTool 代理，
  // 前端收到的 toolName 是 ExecuteDeferredTool，需从结果 JSON 中解析真实工具名。
  const { effectiveToolName, effectiveContent } = resolveEffectiveTool(message);

  // 生成类工具：运行中/完成/失败三态卡片（含内联媒体预览）。
  if (CREATIVE_TOOLS.has(toolName) || CREATIVE_TOOLS.has(effectiveToolName)) {
    return <CreativeProgressCard message={message} />;
  }

  // 截图类工具：优先内联图片化呈现。
  if (SCREENSHOT_TOOLS.has(toolName) || SCREENSHOT_TOOLS.has(effectiveToolName)) {
    const media = detectMedia(effectiveContent || content);
    if (media) return <InlineMediaPreview media={media} />;
  }

  // speak（语音合成）：结果 {path, sample_rate, ...} 的 WAV 产物内联播放
  // （产物在 data_dir 下、工作区外，InlineMediaPreview 经 /v1/tts/audio 读取）。
  if (toolName === "speak" || effectiveToolName === "speak") {
    const media = detectMedia(effectiveContent || content);
    if (media) return <InlineMediaPreview media={media} />;
  }

  // ComfyUI 工具：执行结果卡片化（产物逐项内联预览，对齐创作工具渲染），
  // 列表/详情结果结构化为工作流目录卡 / 参数详情卡；deferred 代理经 effectiveToolName 解包识别。
  if (toolName === "comfy_run_workflow" || effectiveToolName === "comfy_run_workflow") {
    return <ComfyRunResultCard message={message} content={effectiveContent || content} />;
  }
  if (toolName === "comfy_list_workflows" || effectiveToolName === "comfy_list_workflows") {
    return <ComfyListResultCard content={effectiveContent || content} />;
  }
  if (toolName === "comfy_get_workflow" || effectiveToolName === "comfy_get_workflow") {
    return <ComfyGetResultCard content={effectiveContent || content} />;
  }

  const data = parseJsonObject(content);

  // 浏览目录（ListDir）：条目列表结构化渲染（目录/文件图标区分，对齐参考样式），
  // 不再展示裸 JSON；entries 缺失时回退原始 JSON。
  if (toolName === "ListDir" || effectiveToolName === "ListDir") {
    const listData = (effectiveContent ? parseJsonObject(effectiveContent) : null) ?? data;
    const entries = Array.isArray(listData?.entries) ? listData.entries : [];
    const items = entries
      .map((e) => (e && typeof e === "object" ? (e as Record<string, unknown>) : null))
      .filter((x): x is Record<string, unknown> => Boolean(x && typeof x.name === "string"));
    if (items.length > 0) {
      return (
        <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60">
          <div className="flex items-center gap-1.5 border-b border-[var(--color-border-default)] px-3 py-1.5 text-[length:var(--wl-meta-size)] font-semibold text-[var(--color-text-tertiary)]">
            <Eye size={12} className="shrink-0" />
            <span>已浏览目录 · {items.length} 项</span>
          </div>
          <div className="max-h-64 divide-y divide-[var(--color-border-default)] overflow-y-auto">
            {items.map((item, i) => {
              const isDir = item.is_dir === true;
              const Icon = isDir ? Folder : FileText;
              return (
                <div key={i} className="flex items-center gap-1.5 px-3 py-1.5 text-[length:var(--wl-sub-size)]">
                  <Icon size={12} className="shrink-0 text-[var(--color-text-tertiary)]" />
                  <span className="truncate font-mono text-[var(--color-text-secondary)]">
                    {String(item.name)}
                    {isDir ? "/" : ""}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      );
    }
  }

  // TodoWrite：待办清单 → 复用 TodoPanel 结构化渲染。数据源 args 优先、结果 JSON
  // 回退（与 TurnGroup 分段口径一致）；live 与历史回读的 content 均为中文摘要，
  // 清单展示不依赖 content（R#8）。
  if (toolName === "TodoWrite" || effectiveToolName === "TodoWrite") {
    const todos = todoListOf(message.toolArgs, effectiveContent || content);
    if (todos && todos.length > 0) return <TodoPanel todos={todos} />;
  }

  // AskUserQuestion（R#7）：提问正文 + 回答结构化渲染（live tool_end 与
  // 历史回读均从结果 JSON 回填 question 字段，两路径展示一致）。
  if (toolName === "AskUserQuestion" && message.toolStatus !== "running" && message.question?.message) {
    const q = message.question;
    return (
      <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2 text-[length:var(--wl-sub-size)]">
        <div className="whitespace-pre-wrap break-words text-[var(--color-text-primary)]">{q.message}</div>
        <div className="mt-1 text-[var(--color-text-secondary)]">
          {q.cancelled ? "（用户跳过回复）" : q.answer ? `回答：${q.answer}` : null}
        </div>
      </div>
    );
  }

  // shell 执行结果：终端式渲染（运行中尚无结果 JSON 时回退，命令取自调用参数）。
  const isShell =
    SHELL_TOOLS.has(toolName) || SHELL_TOOLS.has(effectiveToolName) || isShellResult(data);
  if (isShell) {
    return <TerminalResultView message={message} data={data} />;
  }

  if (!data) return null;

  const isSearch = ["Grep", "Glob"].includes(toolName);
  const isFileChange = ["EditFile", "WriteFile"].includes(toolName);

  if (isSearch) {
    const items = buildListEntries(data);
    if (items.length > 0) {
      return (
        <div className="rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
          <div className="flex items-center gap-1.5 border-b border-[var(--color-border-default)] px-3 py-1.5">
            <Search size={12} className="text-[var(--color-text-tertiary)]" />
            <span className="text-[length:var(--wl-meta-size)] font-semibold text-[var(--color-text-secondary)]">
              搜索结果 · {items.length}
            </span>
          </div>
          <div className="max-h-64 divide-y divide-[var(--color-border-subtle)] overflow-auto">
            {items.map((item, i) => (
              <div key={i} className="px-3 py-1.5">
                <div className="truncate font-mono text-[length:var(--wl-sub-size)] text-[var(--color-text-primary)]">{item.title}</div>
                {item.snippet && (
                  <div className="mt-0.5 line-clamp-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
                    {item.snippet}
                  </div>
                )}
              </div>
            ))}
          </div>
        </div>
      );
    }
  }

  if (isFileChange && resultHasDiff(content)) {
    return <FileDiffCard content={content} />;
  }

  return null;
}

/** 工具步骤的展开详情面板：错误面板（灰底）+ 分类型结构化结果 + 原始 JSON 回退。 */
export function ToolDetail({ message }: { message: Message }) {
  const [expanded, setExpanded] = useState(false);
  const isError = message.toolStatus === "error";
  const body = isError ? message.toolReason || message.content : message.content;
  const MAX = 1500;

  const structured = useMemo(() => {
    if (isError) return null;
    return renderStructured(message);
  }, [message, isError]);

  // 结构化视图已完整呈现结果时（创作/截图卡片、命令/路径/搜索等结构化卡片），
  // 隐藏原始 JSON 正文，避免重载后与结构化渲染重复展示；纯文本结果（无结构化）仍保留正文。
  const suppressBody = !isError && Boolean(structured);
  // 参数流式生成中（tool_call_delta 累积的 streamingArgs 存在）：等宽块渲染参数流，
  // 抑制普通正文框（进度短语已在行头展示，避免重复）。
  const streamingArgsLive = !isError && message.toolStatus === "running" && message.streamingArgs != null;

  const truncated = body.length > MAX;
  const shown = expanded ? body : body.slice(0, MAX);

  return (
    <div className="mt-1 space-y-2">
      {isError && (
        <div className="rounded-sm border border-[var(--color-error)] bg-[var(--color-error-subtle)] px-3 py-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-secondary)]">
          <div className="flex items-center gap-1 font-semibold text-[var(--color-error)]">
            <AlertTriangle size={12} />
            工具执行失败
          </div>
          <div className="mt-0.5 whitespace-pre-wrap break-words">{message.toolReason || message.content}</div>
        </div>
      )}

      {!isError && structured}

      {/* 参数流式生成中：等宽块实时渲染参数流（tool_call_delta 累积的 streamingArgs） */}
      {streamingArgsLive && (
        <div className="rounded-sm bg-[var(--color-bg-input)] px-3 py-2 text-[length:var(--wl-sub-size)]">
          <pre className="max-h-48 overflow-y-auto whitespace-pre-wrap break-all font-mono text-[var(--color-text-secondary)]">
            {message.streamingArgs}
          </pre>
        </div>
      )}

      {!isError && !suppressBody && body && !streamingArgsLive && (
        <div className="rounded-sm bg-[var(--color-bg-input)] px-3 py-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-secondary)]">
          <div className="whitespace-pre-wrap break-words min-w-0">
            {shown}
            {truncated && !expanded && <span className="text-[var(--color-text-tertiary)]">…</span>}
          </div>
          {truncated && (
            <div
              onClick={() => setExpanded((v) => !v)}
              className="mt-1 flex w-fit cursor-pointer items-center gap-1 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-secondary)]"
            >
              {expanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
              <span>{expanded ? "收起" : "展开完整结果"}</span>
            </div>
          )}
        </div>
      )}

      {message.toolStatus === "running" && !body && (
        <div className="rounded-sm bg-[var(--color-bg-input)] px-3 py-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
          执行中… 暂无输出
        </div>
      )}
    </div>
  );
}
