// 轨迹详情面板（对齐 dsh TrajectoryDetailPanel）：
// Tab 组合按 kind 生成（tool：概述/参数/结果/耗时/来源；其余：概述/预览/原始内容/来源），
// 换记录时回退到最近可用 Tab；头部 42px + Tab 条 34px。
import { useEffect, useMemo, useState } from "react";
import { CheckCircle2, Info, Sparkles, User as UserIcon, Wrench, X, XCircle } from "lucide-react";
import type { Message } from "../../types/chat";
import type { TokenUsage } from "../../types/engine";
import type { RowKind } from "./layout";
import { toolArgsText } from "./kindStyle";
import { Tooltip } from "../common/Tooltip";
import { cacheHitRate, formatCacheHitPercent } from "../../utils/tokenUsage";

/** 单步用量明细行（ADR-016 D3 第三展示面）：未缓存输入 / 缓存读 / 缓存写 / 输出 / 命中率 / 费用。
 *  命中率为三桶派生（读 ÷ 三桶之和），无缓存活动时不显示命中率行（不显示 0%）。 */
function StepUsageDetail({ usage }: { usage: TokenUsage }) {
  const hitRate = cacheHitRate(usage);
  return (
    <>
      <div className="flex gap-2">
        <dt className="shrink-0 text-[var(--color-text-tertiary)]">未缓存输入</dt>
        <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
          {usage.input_tokens.toLocaleString()}
        </dd>
      </div>
      {usage.cache_read_tokens > 0 && (
        <div className="flex gap-2">
          <dt className="shrink-0 text-[var(--color-text-tertiary)]">缓存读</dt>
          <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
            {usage.cache_read_tokens.toLocaleString()}
          </dd>
        </div>
      )}
      {usage.cache_write_tokens > 0 && (
        <div className="flex gap-2">
          <dt className="shrink-0 text-[var(--color-text-tertiary)]">缓存写</dt>
          <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
            {usage.cache_write_tokens.toLocaleString()}
          </dd>
        </div>
      )}
      {hitRate !== null && (
        <div className="flex gap-2">
          <dt className="shrink-0 text-[var(--color-text-tertiary)]">缓存命中</dt>
          <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
            {formatCacheHitPercent(hitRate)}
          </dd>
        </div>
      )}
      <div className="flex gap-2">
        <dt className="shrink-0 text-[var(--color-text-tertiary)]">输出</dt>
        <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
          {usage.output_tokens.toLocaleString()}
        </dd>
      </div>
      <div className="flex gap-2">
        <dt className="shrink-0 text-[var(--color-text-tertiary)]">费用</dt>
        <dd className="font-mono text-[var(--color-text-primary)] tabular-nums">
          ${usage.cost_usd.toFixed(4)}
        </dd>
      </div>
    </>
  );
}

/** 详情面板 Tab 键（对齐 dsh detailTabs 的 kind 矩阵）。 */
type DetailTab = "overview" | "preview" | "raw" | "source" | "payload" | "result" | "timing";

/** Tab 文案。 */
const TAB_LABEL: Record<DetailTab, string> = {
  overview: "概述",
  preview: "预览",
  raw: "原始内容",
  source: "来源",
  payload: "参数",
  result: "结果",
  timing: "耗时",
};

/** 按 kind 生成 Tab 组合（对齐 dsh detailTabs）：
 *  - tool：概述 / 参数 / 结果 / 耗时（有调用 ID 或附件时 + 来源）；
 *  - user / assistant / thinking / context / compacted：概述 / 预览 / 原始内容（+ 来源）。 */
function detailTabs(kind: RowKind, message: Message): DetailTab[] {
  const hasSource = Boolean(message.toolCallId || message.attachments?.length);
  if (kind === "tool") {
    const tabs: DetailTab[] = ["overview"];
    if (message.toolArgs && Object.keys(message.toolArgs).length > 0) tabs.push("payload");
    if (message.content) tabs.push("result");
    tabs.push("timing");
    if (hasSource) tabs.push("source");
    return tabs;
  }
  const tabs: DetailTab[] = ["overview", "preview", "raw"];
  if (hasSource) tabs.push("source");
  return tabs;
}

export function TrajectoryDetailPanel({
  message,
  kind,
  onClose,
}: {
  message: Message;
  kind: RowKind;
  onClose: () => void;
}) {
  const tabs = useMemo(() => detailTabs(kind, message), [kind, message]);
  // Tab 记忆（对齐 dsh tabHistory）：换记录时回退到最近可用 Tab，默认概述。
  const [tab, setTab] = useState<DetailTab>("overview");
  useEffect(() => {
    if (!tabs.includes(tab)) setTab(tabs[0]);
  }, [tabs, tab]);
  const isTool = kind === "tool";
  const isError = message.toolStatus === "error";

  return (
    <div className="flex h-full flex-col border-l border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
      {/* 详情头（42px） */}
      <div className="flex h-[42px] shrink-0 items-center justify-between border-b border-[var(--color-border-default)] pl-3 pr-2">
        <span className="flex items-center gap-1.5 text-12 font-medium text-[var(--color-text-primary)]">
          {kind === "tool" ? (
            <>
              <Wrench size={12} />
              工具调用详情
            </>
          ) : kind === "user" ? (
            <>
              <UserIcon size={12} />
              用户输入详情
            </>
          ) : kind === "assistant" ? (
            <>
              <Sparkles size={12} />
              助手消息详情
            </>
          ) : (
            <>
              <Info size={12} />
              事件详情
            </>
          )}
        </span>
        <Tooltip content="关闭详情" side="top">
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭详情"
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <X size={14} />
          </button>
        </Tooltip>
      </div>
      {/* Tab 条（34px） */}
      <div role="tablist" className="flex h-[34px] shrink-0 items-center gap-1 border-b border-[var(--color-border-default)] px-2">
        {tabs.map((key) => (
          <button
            key={key}
            type="button"
            role="tab"
            aria-selected={tab === key}
            onClick={() => setTab(key)}
            className={`flex h-6 items-center rounded-sm px-2 text-12 transition-colors ${
              tab === key
                ? "bg-[var(--color-bg-hover)] text-[var(--color-text-primary)]"
                : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            {TAB_LABEL[key]}
          </button>
        ))}
      </div>
      {/* 详情体 */}
      <div className="min-h-0 flex-1 overflow-y-auto p-3 text-12">
        {tab === "overview" && (
          <dl className="flex flex-col gap-2">
            <div className="flex gap-2">
              <dt className="shrink-0 text-[var(--color-text-tertiary)]">状态</dt>
              <dd className={`flex items-center gap-1 ${isError ? "text-[var(--color-error)]" : "text-[var(--color-text-primary)]"}`}>
                {isError ? <XCircle size={12} /> : <CheckCircle2 size={12} />}
                {isError ? "失败" : "已完成"}
              </dd>
            </div>
            {message.model && (
              <div className="flex gap-2">
                <dt className="shrink-0 text-[var(--color-text-tertiary)]">模型</dt>
                <dd className="text-[var(--color-text-primary)]">{message.model}</dd>
              </div>
            )}
            {message.timestamp && (
              <div className="flex gap-2">
                <dt className="shrink-0 text-[var(--color-text-tertiary)]">时间</dt>
                <dd className="text-[var(--color-text-primary)]">{message.timestamp}</dd>
              </div>
            )}
            {isTool && message.toolName && (
              <div className="flex gap-2">
                <dt className="shrink-0 text-[var(--color-text-tertiary)]">工具调用</dt>
                <dd className="font-mono text-[var(--color-text-primary)]">{message.toolName}</dd>
              </div>
            )}
          </dl>
        )}
        {tab === "preview" && (
          <p className="whitespace-pre-wrap break-words text-[var(--color-text-primary)]">
            {message.content || "无内容"}
          </p>
        )}
        {tab === "raw" && (
          <pre className="overflow-x-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] p-2 font-mono text-[var(--color-text-secondary)]">
            {message.content || "无内容"}
          </pre>
        )}
        {tab === "payload" && (
          <pre className="overflow-x-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] p-2 font-mono text-[var(--color-text-secondary)]">
            {toolArgsText(message) || "无参数"}
          </pre>
        )}
        {tab === "result" && (
          <pre className="overflow-x-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] p-2 font-mono text-[var(--color-text-secondary)]">
            {message.content || "无结果"}
          </pre>
        )}
        {tab === "timing" && (
          <dl className="flex flex-col gap-2">
            <div className="flex gap-2">
              <dt className="shrink-0 text-[var(--color-text-tertiary)]">开始</dt>
              <dd className="font-mono text-[var(--color-text-primary)]">{message.timestamp || "—"}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="shrink-0 text-[var(--color-text-tertiary)]">完成</dt>
              <dd className="font-mono text-[var(--color-text-primary)]">{message.completedAt || "—"}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="shrink-0 text-[var(--color-text-tertiary)]">状态</dt>
              <dd className="text-[var(--color-text-primary)]">{message.toolStatus ?? "—"}</dd>
            </div>
            {message.stepUsage && <StepUsageDetail usage={message.stepUsage} />}
            {message.toolReason && (
              <div className="flex gap-2">
                <dt className="shrink-0 text-[var(--color-text-tertiary)]">说明</dt>
                <dd className="text-[var(--color-text-primary)]">{message.toolReason}</dd>
              </div>
            )}
          </dl>
        )}
        {tab === "source" && (
          <dl className="flex flex-col gap-2">
            <div className="flex gap-2">
              <dt className="shrink-0 text-[var(--color-text-tertiary)]">来源</dt>
              <dd className="text-[var(--color-text-primary)]">
                {kind === "user" ? "用户" : kind === "tool" ? "工具" : "助手"}
              </dd>
            </div>
            {message.toolCallId && (
              <div className="flex gap-2">
                <dt className="shrink-0 text-[var(--color-text-tertiary)]">调用 ID</dt>
                <dd className="font-mono text-[var(--color-text-primary)]">{message.toolCallId}</dd>
              </div>
            )}
          </dl>
        )}
      </div>
    </div>
  );
}
