import { memo, useState } from "react";
import type { Message } from "../../../types/chat";
import { AlertTriangle } from "lucide-react";
import {
  humanizeTool,
  FILE_TOOL_GROUPS,
  SHELL_TOOLS,
  SUBAGENT_TOOLS,
  TOOL_LABELS,
  toolArgPath,
} from "../../../constants/toolNames";
import { toolGlyph } from "../../../constants/iconTones";
import { dispatchAvatarUrl } from "../../../constants/agentAvatars";
import { useSessionArtifactStore } from "../../../store/sessionArtifactStore";
import { ToolDetail, FileDiffCard, resultHasDiff } from "./ToolDetail";
import { SubAgentBranch } from "./SubAgentBranch";
import { WorkflowBranch } from "../../workflow/WorkflowBranch";
import { Tooltip } from "../../common/Tooltip";

/** 判断提问结果是否为用户跳过（引擎在取消时返回 {"cancelled":true}，状态仍为成功）。 */
function questionSkipped(content?: string): boolean {
  if (!content) return false;
  try {
    const parsed = JSON.parse(content) as { cancelled?: unknown };
    return parsed.cancelled === true;
  } catch {
    return false;
  }
}

/** 从工具结果 JSON 提取耗时（口径与 ToolDetail 的 duration_ms 结构化字段一致）。
 *  deferred 工具回退到 result.duration_ms；取不到返回 null（不展示徽标）。 */
function resultDurationMs(content?: string): number | null {
  if (!content) return null;
  try {
    const parsed = JSON.parse(content) as {
      duration_ms?: unknown;
      result?: { duration_ms?: unknown } | null;
    };
    if (typeof parsed.duration_ms === "number") return parsed.duration_ms;
    if (typeof parsed.result?.duration_ms === "number") return parsed.result.duration_ms;
    return null;
  } catch {
    return null;
  }
}

/** 毫秒 → 灰阶 humanized 时长：999ms 内展示 ms，60s 内展示 1 位小数秒，更长展示分秒。 */
function humanizeDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const seconds = ms / 1000;
  if (seconds < 60) return `${seconds.toFixed(1)}s`;
  const minutes = Math.floor(seconds / 60);
  return `${minutes}m ${Math.round(seconds - minutes * 60)}s`;
}

/** 人性化步骤行：行首示意图标（兼状态色）+ 中文一句话 + 徽章 + raw 详情。
 *  memo：过程区数百行中仅被流式事件替换的消息（新对象身份）需要重渲染，
 *  未变消息（store 身份稳定）浅比较即 bail。 */
export const StepRow = memo(function StepRow({ message }: { message: Message }) {
  // 委派工具本身（SpawnAgent/worker/DelegateToExpert）或携带子智能体运行数据
  // （历史/进度/结果）的消息均视为子智能体分支；团队成员消息虽有 subagent 身份
  // 标识，但普通工具应走 ToolDetail 渲染。
  const sub = message.subagent;
  const isSubagent = Boolean(
    sub && (sub.history?.length || sub.progress || sub.result || SUBAGENT_TOOLS.has(sub.label)),
  );
  // 子智能体分支（含实时进度/历史）默认展开，让流式阶段的实时消息无需点击即可见；
  // 其它工具步骤默认折叠。工作流消息同样走折叠分支（分支体即 WorkflowBranch）。
  const [raw, setRaw] = useState(isSubagent);
  const workflow = message.workflow;
  const isQuestion = message.toolName === "AskUserQuestion";
  // AskUserQuestion 分阶段文案：需要询问用户（running）→ 收到用户回复 /
  // 用户跳过回复（finished）。跳过 = 结果 JSON cancelled（优先 question 字段，
  // 旧数据回退 content 解析；字段由 tool_end / toMessage 共用 helper 回填，R#7）。
  const askPhrase = isQuestion
    ? message.toolStatus === "success"
      ? (message.question?.cancelled ?? questionSkipped(message.content))
        ? "用户跳过回复"
        : "收到用户回复"
      : message.toolStatus === "error"
        ? "用户跳过回复"
        : "需要询问用户"
    : null;
  // shell 步骤行不展示命令文本（完整命令与输出在展开详情终端卡片中查看），
  // 改为展示模型给出的命令描述（description）：它是这一步的对外语义标签；
  // 缺失描述时回退「运行命令」。
  const isShellTool = SHELL_TOOLS.has(message.toolName || "");
  const shellDescription =
    isShellTool && typeof message.toolArgs?.description === "string"
      ? message.toolArgs.description.trim()
      : "";
  const { pre, obj, post } = askPhrase
    ? { pre: askPhrase, obj: "", post: "" }
    : isShellTool
      ? { pre: shellDescription || TOOL_LABELS[message.toolName || ""] || "运行命令", obj: "", post: "" }
      : humanizeTool(
          message.toolName || (isSubagent ? message.subagent?.label || "subagent" : ""),
          message.toolArgs,
        );

  // 分类图标：行首唯一图标，兼作状态指示（示意 icon + 颜色变化，不再叠加状态圆圈）：
  // 成功 / 已中断 = 中性灰；失败 = 错误红；运行中 = 强调色 + 呼吸动画。
  // 派发类工具（SpawnAgent/Worker/DelegateToExpert）改用分类头像图替代示意 icon。
  const Glyph = toolGlyph(message.toolName || (isSubagent ? message.subagent?.label || "" : ""));
  const dispatchAvatar = dispatchAvatarUrl(message.toolName || "", message.toolArgs);
  const glyphClass =
    message.toolStatus === "success" || message.toolStatus === "interrupted"
      ? "text-[var(--color-text-tertiary)]"
      : message.toolStatus === "error"
        ? "text-[var(--color-error)]"
        : "animate-pulse text-[var(--color-accent)]";

  // 文件族工具（读取/查看图片/写入）且宾语恰为参数路径时，宾语渲染为可点击链接（Canvas 打开）。
  const filePath = toolArgPath(message.toolArgs);
  const objClickable =
    Boolean(obj) && Boolean(FILE_TOOL_GROUPS[message.toolName || ""]) && obj === filePath;

  // 文件族步骤（读取/查看图片）成功后无需展开结果：点击文件名即可打开查看，
  // 展开原始 JSON 属于重复；编辑类（写入/编辑）成功且携带 diff 时「文件变更」
  // 卡片内联常显（对齐 dsh 行内 diff），同样无需展开——不依赖展开态，会话切换后
  // 随历史回读直接渲染。
  const isFileTool = Boolean(FILE_TOOL_GROUPS[message.toolName || ""]);
  const isEditFamily =
    isFileTool &&
    FILE_TOOL_GROUPS[message.toolName || ""].family === "write" &&
    message.toolStatus === "success" &&
    resultHasDiff(message.content);
  const fileStepDone = isFileTool && message.toolStatus === "success";

  // running 状态强制可展开，便于提前查看实时输出；content 为空时显示占位。
  // 失败步骤一律可展开（C-5）：错误信息可能只落在 toolReason（如「not a file」），
  // content 为空时旧口径会连详情入口都不给，失败原因彻底不可见。
  const showDetail =
    !fileStepDone &&
    (isQuestion ||
      isSubagent ||
      message.toolStatus === "running" ||
      message.toolStatus === "error" ||
      Boolean(message.content));

  // 耗时徽标：仅工具成功结束且结果 JSON 带时长时展示（灰阶、行尾）。
  const durationMs =
    message.toolStatus === "success" ? resultDurationMs(message.content) : null;

  return (
    <div className="group/step">
      <div
        onClick={() => showDetail && setRaw((v) => !v)}
        // 可展开行补键盘语义：纯 div + onClick 既无法 Tab 聚焦，也无 Enter/Space
        // 响应（失败步骤的错误原因只能靠鼠标点开，C-5）。
        role={showDetail ? "button" : undefined}
        tabIndex={showDetail ? 0 : undefined}
        aria-expanded={showDetail ? raw : undefined}
        onKeyDown={(e) => {
          if (!showDetail || (e.key !== "Enter" && e.key !== " ")) return;
          e.preventDefault();
          setRaw((v) => !v);
        }}
        className={`flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)] focus-visible:bg-[var(--color-bg-hover)] focus-visible:outline-none ${
          showDetail ? "cursor-pointer" : "cursor-default"
        }`}
      >
        <span className="flex w-3.5 shrink-0 items-center justify-center">
          {dispatchAvatar ? (
            <img
              src={dispatchAvatar}
              alt=""
              className={`h-3.5 w-3.5 rounded-[4px] object-cover ${message.toolStatus === "running" ? "animate-pulse" : ""}`}
            />
          ) : (
            <Glyph size={13} className={glyphClass} />
          )}
        </span>
        {/* 单行显示（对齐 dsh 步骤行）：长路径/长命令一律省略号截断，不换行；
            完整内容经 Tooltip 悬停查看，路径类仍可点击在 Canvas 打开。 */}
        <span className="min-w-0 flex-1 truncate text-[length:var(--wl-step-size)] leading-[1.6]">
          <span className="text-[var(--color-text-secondary)]">{pre}</span>
          {objClickable ? (
            <Tooltip content={filePath} variant="multiline" side="top" wrapperClassName="inline">
              <span
                onClick={(e) => {
                  e.stopPropagation();
                  useSessionArtifactStore.getState().openFilePath(filePath);
                }}
                className="text-[var(--color-text-secondary)] underline decoration-[var(--color-border-strong)] underline-offset-2 transition-colors hover:text-[var(--color-text-primary)]"
              >
                {obj}
              </span>
            </Tooltip>
          ) : (
            <Tooltip content={obj} variant="multiline" side="top" wrapperClassName="inline">
              <span className="text-[var(--color-text-secondary)]">{obj}</span>
            </Tooltip>
          )}
          {post && <span className="text-[var(--color-text-secondary)]">{post}</span>}
        </span>

        {/* AI 审核闸门标记（ADR-020）：行尾小色块——放行绿 / 拒绝红 / 未完成警示黄，
            风险级别与审核意见悬停提示，不展开成长文本行。 */}
        {message.aiReviewed && (
          <Tooltip
            content={
              [
                message.aiReviewed.risk ? `风险：${message.aiReviewed.risk}` : null,
                message.aiReviewed.reason ? message.aiReviewed.reason : null,
              ]
                .filter(Boolean)
                .join(" · ") || "AI 审核"
            }
            variant="multiline"
            side="top"
            wrapperClassName="inline-flex shrink-0"
          >
            <span
              className={`shrink-0 rounded-sm px-1 text-[length:var(--wl-meta-size)] leading-[1.6] ${
                message.aiReviewed.decision === "deny"
                  ? "bg-[var(--color-error-subtle)] text-[var(--color-error)]"
                  : message.aiReviewed.decision === "failed"
                    ? "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]"
                    : "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
              }`}
            >
              {message.aiReviewed.decision === "allow"
                ? "AI放行"
                : message.aiReviewed.decision === "deny"
                  ? "AI拒绝"
                  : "AI未完成"}
            </span>
          </Tooltip>
        )}

        {message.toolStatus === "error" && (
          // 失败徽标（C-5）：错误红底 + 警示图标，与成功步骤的中性灰明确区分；
          // 失败原因需点开「详情」查看（ToolDetail 的错误面板已就绪）。
          <span className="flex shrink-0 items-center gap-0.5 rounded-sm bg-[var(--color-error-subtle)] px-1 text-[length:var(--wl-meta-size)] leading-[1.6] text-[var(--color-error)]">
            <AlertTriangle size={10} />
            失败
          </span>
        )}

        {durationMs !== null && (
          <Tooltip content={`耗时 ${durationMs}ms`} side="top">
            <span className="shrink-0 text-[length:var(--wl-meta-size)] tabular-nums text-[var(--color-text-quaternary)]">
              {humanizeDuration(durationMs)}
            </span>
          </Tooltip>
        )}

        {showDetail && (
          <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] transition-opacity group-hover/step:opacity-100 opacity-0">
            {raw ? "收起" : "详情"}
          </span>
        )}
      </div>

      {isEditFamily && (
        <div className="mt-1">
          <FileDiffCard content={message.content} />
        </div>
      )}

      {raw && showDetail && (workflow ? <WorkflowBranch runId={workflow.run_id} name={workflow.name} /> : isSubagent ? <SubAgentBranch message={message} /> : <ToolDetail message={message} />)}
    </div>
  );
});
StepRow.displayName = "StepRow";
