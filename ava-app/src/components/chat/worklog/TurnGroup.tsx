import { Fragment, useContext, useEffect, useMemo, useRef, useState } from "react";
import { CheckCircle2, ChevronDown, ChevronLeft, ChevronRight, Layers, ListChecks, Loader2 } from "lucide-react";
import { ChatScrollControlContext, prefersReducedMotion } from "../../../hooks/useChatScrollFollow";
import { MAIN_AGENT_AVATAR } from "../../../constants/agentAvatars";
import type { Message } from "../../../types/chat";
import type { ContextEntry } from "../../../types/engine";
import { MessageItem } from "../MessageItem";
import { ProcessRowSeat } from "./ProcessRowSeat";
import { AgentResponsePlaceholder } from "./AgentResponsePlaceholder";
import { groupFileToolBlocks, ToolStepGroup, type FileGroupNode } from "./ToolStepGroup";
import { turnCacheHitText, turnDurationText, type Turn, type TurnBlock } from "./util";
import { todoListOf } from "../../../utils/todoDisplay";
import { humanizeEngineError } from "../../../utils/engineErrorText";
import { Collapse } from "../../common/Collapse";
import { Tooltip } from "../../common/Tooltip";

/** 过程区渲染节点：过程块（含按发生时间真实落位的各类 notice）。 */
type ProcNode = { kind: "block"; block: TurnBlock };

interface TurnGroupProps {
  turn: Turn;
  /** 该 turn 是否进行中（流式）：进行中过程区实时展开；结束后自动折叠为任务耗时摘要行 */
  streaming?: boolean;
  /** 加载中且尚未出现任何可见活动（工具/正文/思考）时显示"正在思考"占位 */
  showPlaceholder?: boolean;
  /** 渲染最终回答（组外）；第二参为失败回合的重试回调（MessageList 按「末轮 +
   *  可重试错误」门控下放），回答操作行据此在分支按钮右侧渲染重试按钮。 */
  renderAnswer?: (m: Message, onRetry?: () => void) => React.ReactNode;
  /** 智能体名称（团队成员传入成员名；缺省为主智能体 Ava） */
  agentName?: string;
  /** 「重试」回调：由 MessageList 按「末轮 + 可重试错误」门控传入；错误回合合成
   *  的错误回复气泡的操作行据此在分支按钮右侧渲染重试按钮。 */
  onRetry?: () => void;
  /** 上下文超限错误回合「继续」回调（与 onRetry 同门控下放）：错误归类 recoverable=continue
   *  时在错误回复气泡操作行渲染继续按钮，点击发送"继续"触发引擎压缩接续本轮。 */
  onContinue?: () => void;
  /** 轮尾附加内容（本轮交付卡片）：错误回合挂入合成错误回复气泡的操作行上方；
   *  无回答且无错误回复时独立渲染（对齐 dsh turn-tail：closing 为空仍渲染 tail）。
   *  正常回答路径由 renderAnswer 的 MessageItem 经 belowContent 承接。 */
  tail?: React.ReactNode;
}

/** turn_context 条目 kind 的中文映射。 */
const CONTEXT_KIND_LABELS: Record<string, string> = {
  system_section: "系统分节",
  meta_context: "元上下文",
  memory_recall: "记忆召回",
  hook_context: "钩子注入",
  tool_pool: "工具下发",
};

/** turn 上下文注入消息行：对齐步骤行形式（图标 + 短语 + 行尾提示），
 *  默认折叠，点击展开注入清单（次要文本色，无横线、无卡片边框）。 */
function TurnContextSummary({ entries }: { entries: ContextEntry[] }) {
  const [open, setOpen] = useState(false);
  const releaseFollow = useReleaseFollow();
  const btnRef = useRef<HTMLButtonElement | null>(null);
  if (entries.length === 0) return null;
  return (
    <div>
      <button
        ref={btnRef}
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
        onClick={() => {
          releaseFollow?.();
          setOpen((v) => !v);
          revealHeader(btnRef.current);
        }}
      >
        <span className="flex w-3.5 shrink-0 items-center justify-center">
          <Layers size={13} className="text-[var(--color-text-quaternary)]" />
        </span>
        <span className="min-w-0 flex-1 text-[length:var(--wl-step-size)] leading-[1.6] text-[var(--color-text-secondary)]">
          上下文注入 · {entries.length} 项
        </span>
        <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          {open ? "收起" : "详情"}
        </span>
      </button>
      {open && (
        <ul className="space-y-1 px-2 pb-1 pl-9 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          {entries.map((entry, i) => (
            <li key={i} className="flex min-w-0 items-baseline gap-2 leading-5">
              <span className="shrink-0">{CONTEXT_KIND_LABELS[entry.kind] ?? entry.kind}</span>
              <span className="shrink-0 opacity-75">{entry.source}</span>
              {entry.detail && entry.detail !== entry.source && (
                <span className="min-w-0 truncate opacity-75">{entry.detail}</span>
              )}
              {entry.chars > 0 && <span className="ml-auto shrink-0">{entry.chars} 字符</span>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** 任务耗时摘要行：turn 完成后的过程区折叠开关（对齐 dsh turnProcess.took「已完成，用时 N」）。
 *  文案降级：耗时不可算 → 「已执行 N 步」；无工具步骤 → 「过程详情」。 */
function TaskSummary({
  turn,
  stepCount,
  open,
  onToggle,
}: {
  turn: Turn;
  stepCount: number;
  open: boolean;
  onToggle: () => void;
}) {
  const duration = turnDurationText(turn);
  const hitText = turnCacheHitText(turn);
  const label = duration
    ? `已完成，用时 ${duration}`
    : stepCount > 0
      ? `已执行 ${stepCount} 步`
      : "过程详情";
  return (
    <button
      type="button"
      className="flex items-center gap-1.5 self-start rounded-sm px-2 py-1 text-left text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)]"
      onClick={onToggle}
    >
      <span>
        {label}
        {hitText && ` · ${hitText}`}
      </span>
      <ChevronRight
        size={12}
        className={`shrink-0 transition-transform ${open ? "rotate-90" : ""}`}
      />
    </button>
  );
}

/** 从 TodoWrite 工具消息提取本次任务清单标题：优先取 in_progress 待办项
 *  （后端按 content 复用 todo id，标题即当前执行项），无进行中项时回退全清单连接串。
 *  清单数据源见 todoListOf（args 优先于结果 JSON，与 chatStore.toMessage 摘要改写共用）。 */
function todoHeaderTitle(m: Message): string | null {
  const todos = todoListOf(m.toolArgs, m.content);
  if (!todos || todos.length === 0) return null;
  const active = todos.find((t) => t.status === "in_progress");
  if (active) return active.activeForm || active.content;
  return todos.map((t) => t.activeForm || t.content).join(" & ");
}

/** 展开折叠段前的统一读者手势：解除贴底跟随。展开增高会被 ResizeObserver
 *  立即钉回底部（渲染帧内 RO 回调在 rAF 之后执行，任何程序化滚动都会被覆盖），
 *  展开内容被顶出视口——故先 releaseFollow 让 RO 跳过本帧及后续跟随。 */
function useReleaseFollow(): (() => void) | null {
  const control = useContext(ChatScrollControlContext);
  return control?.releaseFollow ?? null;
}

/** 展开后把段头滚回可见区（follow 已解除时段头通常不动，此为兜底）。 */
function revealHeader(btn: HTMLElement | null) {
  requestAnimationFrame(() => {
    btn?.scrollIntoView({
      block: "nearest",
      behavior: prefersReducedMotion() ? "instant" : "smooth",
    });
  });
}

/** todo header 折叠行：状态图标 + 当前执行待办标题（in_progress 项，按 todo id
 *  定位身份），折叠本次 TodoWrite 之后的段落消息；展开列表内部保留竖线
 *  （全应用唯一竖线处）。 */
function TodoGroupHeader({
  headerBlock,
  nodes,
  running,
  renderNodes,
}: {
  headerBlock: TurnBlock;
  nodes: ProcNode[];
  running: boolean;
  renderNodes: (nodes: ProcNode[]) => React.ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const releaseFollow = useReleaseFollow();
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const title = todoHeaderTitle(headerBlock.message) ?? "任务清单";
  return (
    <div>
      <button
        ref={btnRef}
        type="button"
        className="flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
        onClick={() => {
          releaseFollow?.();
          setOpen((v) => !v);
          revealHeader(btnRef.current);
        }}
      >
        <span className="flex w-3.5 shrink-0 items-center justify-center">
          {running ? (
            <Loader2 size={13} className="animate-spin text-[var(--color-accent)]" />
          ) : (
            <CheckCircle2 size={13} className="text-[var(--color-success)]" />
          )}
        </span>
        <Tooltip content={title} variant="multiline" wrapperClassName="min-w-0 flex-1">
          <span
            className={`block truncate text-[length:var(--wl-step-size)] leading-[1.6] ${
              running ? "text-[var(--color-text-secondary)]" : "text-[var(--color-text-tertiary)]"
            }`}
          >
            {title}
          </span>
        </Tooltip>
        <span className="flex shrink-0 items-center gap-1.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
          <ListChecks size={12} />
          <ChevronRight size={12} className={`transition-transform ${open ? "rotate-90" : ""}`} />
        </span>
      </button>
      {/* 段内消息：默认折叠，展开后带竖线缩进（竖线仅存在于此） */}
      {open && (
        <div className="mb-1 ml-[15px] flex flex-col gap-[var(--msg-group-gap)] border-l-2 border-[var(--color-border-default)] pl-3">
          {renderNodes(nodes)}
        </div>
      )}
    </div>
  );
}

/** 错误「技术详情」折叠行：原始错误串默认收起，排障信息不丢又不干扰阅读。 */
function ErrorDetailToggle({ detail }: { detail: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="mt-1 px-2">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="flex w-fit items-center gap-1 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-secondary)]"
      >
        {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        <span>技术详情</span>
      </button>
      <Collapse open={open}>
        <pre className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-sm bg-[var(--color-bg-input)] px-3 py-2 font-mono text-11 text-[var(--color-text-tertiary)]">
          {detail}
        </pre>
      </Collapse>
    </div>
  );
}

/** 轮次容器：身份头（顶格）→ 任务耗时摘要行（完成后折叠）→ 过程区（无竖线左对齐）→ 组外回答。
 *  过程区含上下文注入 / todo 折叠段 / 思考 / 工具步骤 / 中间叙述，完成后默认折叠仅保留
 *  摘要行 + 最终回答；流式进行中实时展开（现状体验），用户手动开合后不再自动折叠。 */
export function TurnGroup({ turn, streaming, showPlaceholder, renderAnswer, agentName, onRetry, onContinue, tail }: TurnGroupProps) {
  // 重新生成版本切换：默认展示最新版本（view = null 时跟随最新），可切回旧版本对比
  // （过程区 + 最终回答整体切换）；多版本时身份头右侧渲染 ‹ n/m › 切换器。
  const [view, setView] = useState<number | null>(null);
  const versions = turn.versions;
  const latest = versions?.length ?? 1;
  const active = view ?? latest;
  const version = versions?.find((v) => v.index === active);
  const blocks = version ? version.blocks : turn.blocks;
  const answer = version ? version.answer : turn.answer;
  const activePos = versions ? versions.findIndex((v) => v.index === active) : -1;
  const tools = blocks.filter((b) => b.kind === "tool");
  const displayName = agentName ?? "Ava";
  // 上下文注入清单（live-only）：持续显示在过程区首位，默认折叠可展开查看明细。
  const turnContextEntries = turn.turnContext ?? [];
  const showTurnContext = turnContextEntries.length > 0;
  const hasProcess = blocks.length > 0 || showTurnContext;
  const versionBtn =
    "flex h-5 w-5 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-secondary)] disabled:cursor-default disabled:opacity-40 disabled:hover:bg-transparent";

  // 过程区折叠：进行中展开、完成后折叠；用户手动开合后不再自动改变。
  const [processOpen, setProcessOpen] = useState(Boolean(streaming));
  const manualRef = useRef(false);
  useEffect(() => {
    if (manualRef.current) return;
    setProcessOpen(Boolean(streaming));
  }, [streaming]);
  const releaseFollow = useReleaseFollow();
  const toggleProcess = () => {
    // 同 TodoGroupHeader：展开属读者手势，先解除贴底跟随再开合
    releaseFollow?.();
    manualRef.current = true;
    setProcessOpen((v) => !v);
  };

  // 过程区分段：按 TodoWrite 分段（携带 in_progress 项的 TodoWrite 开启一个 todo 段，
  // 段内消息折叠在其 header 下；纯完成更新不开新段并入当前段）。各类 notice 作为
  // 普通过程块随 blocks 按发生时间落位。
  const processSegments = useMemo(() => {
    const segs: { header?: TurnBlock; nodes: ProcNode[] }[] = [{ nodes: [] }];
    for (const b of blocks) {
      const last = segs[segs.length - 1];
      if (b.kind === "tool" && b.message.toolName === "TodoWrite") {
        const todos = todoListOf(b.message.toolArgs, b.message.content);
        if (todos === null || todos.some((t) => t.status === "in_progress")) {
          segs.push({ header: b, nodes: [] });
          continue;
        }
      }
      last.nodes.push({ kind: "block", block: b });
    }
    return segs;
  }, [blocks]);

  // 节点渲染：单行走 ProcessRowSeat（仅持稳定 id/kind，消息由 Seat 自订阅，变更行
  // 级收敛）；同族文件工具组（≥2 条）渲染为聚合行（成员逐元素比较 bail），单条回退
  // Seat 步骤行。thinking 块是合成块（id 不在消息索引内），文本随 props 下发。
  const renderNode = (node: TurnBlock | FileGroupNode) => {
    if (node.kind === "file-group") {
      return node.messages.length === 1 ? (
        <ProcessRowSeat key={node.messages[0].id} id={node.messages[0].id} kind="tool" />
      ) : (
        <ToolStepGroup key={`file-group-${node.messages[0].id}`} messages={node.messages} />
      );
    }
    return (
      <ProcessRowSeat
        key={node.message.id}
        id={node.message.id}
        kind={node.kind}
        thinking={node.message.thinking}
      />
    );
  };

  // 段内节点渲染：中置压缩通知渲染为独立 MessageItem（分隔线/运行卡片）；
  // 连续块运行先做同族文件工具聚合再逐节点渲染（通知切断运行，避免跨压缩误聚合）。
  const renderNodes = (nodes: ProcNode[]) => {
    const out: React.ReactNode[] = [];
    let run: TurnBlock[] = [];
    const flushRun = () => {
      if (run.length > 0) {
        out.push(...groupFileToolBlocks(run).map(renderNode));
        run = [];
      }
    };
    for (const n of nodes) {
      run.push(n.block);
    }
    flushRun();
    return out;
  };

  // 错误回复合成：当前查看的版本以可重试错误收尾且无最终回答时，在回答位置合成一个
  // 错误回复气泡（与正常回答同构，live/历史一致）。
  // 文案人话化：后端/供应商直出的技术串（`HTTP 请求失败: error sending request …`）
  // 不再直接进气泡正文，改为一句可读主因 + 处置建议；原始串收进下方「技术详情」折叠，
  // 排障信息不丢。
  // 重试按钮在其操作行（分支按钮右侧，由 MessageList 门控下放 onRetry）。
  const lastError = [...blocks].reverse().find(
    (b) => b.kind === "tool" && b.message.retriable && b.message.toolStatus === "error",
  );
  const errorText = lastError ? humanizeEngineError(lastError.message.content) : null;
  const errorReply: Message | null =
    !answer && lastError && errorText
      ? {
          id: `error-reply-${turn.id}`,
          role: "assistant",
          content: errorText.hint ? `${errorText.summary}\n\n${errorText.hint}` : errorText.summary,
          timestamp: lastError.message.timestamp,
          sessionId: lastError.message.sessionId,
        }
      : null;
  // 轮耗时（user → answer 时间差）：纯文本轮完成页脚使用（有过程区轮次由 TaskSummary 自行计算）。
  const duration = turnDurationText(turn);
  // 轮级缓存命中（ADR-016 D3 第二展示面）：无 stepUsage（历史回读）或无缓存活动时为 null。
  const hitText = turnCacheHitText(turn);

  return (
    <div className="flex flex-col">
      {/* 智能体身份头：头像顶格，过程区/摘要行/最终回答均与头像左缘对齐 */}
      <div className="mb-2 flex items-center gap-2">
        <div className="flex h-7 w-7 shrink-0 items-center justify-center overflow-hidden rounded-lg bg-[var(--color-bg-active)] text-[var(--color-text-secondary)]">
          <img src={MAIN_AGENT_AVATAR} alt="Ava" className="h-full w-full object-cover" />
        </div>
        <span className="text-[length:var(--wl-step-size)] font-semibold text-[var(--color-text-primary)]">{displayName}</span>
        {streaming && (
          <span className="text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">思考中</span>
        )}
        {/* 重新生成版本切换器（‹ n/m ›）：多版本时可切回旧版本对比，边界禁用 */}
        {versions && versions.length > 1 && (
          <div className="ml-auto flex shrink-0 items-center gap-0.5 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
            <Tooltip
              content={activePos > 0 ? `查看第 ${versions[activePos - 1].index} 个版本` : "已是最早版本"}
              side="top"
            >
              <button
                type="button"
                className={versionBtn}
                aria-label="上一个版本"
                disabled={activePos <= 0}
                onClick={() => activePos > 0 && setView(versions[activePos - 1].index)}
              >
                <ChevronLeft size={12} />
              </button>
            </Tooltip>
            <span className="shrink-0 tabular-nums">{active}/{latest}</span>
            <Tooltip
              content={
                activePos >= 0 && activePos < versions.length - 1
                  ? `查看第 ${versions[activePos + 1].index} 个版本`
                  : "已是最新版本"
              }
              side="top"
            >
              <button
                type="button"
                className={versionBtn}
                aria-label="下一个版本"
                disabled={activePos < 0 || activePos >= versions.length - 1}
                onClick={() => activePos < versions.length - 1 && setView(versions[activePos + 1].index)}
              >
                <ChevronRight size={12} />
              </button>
            </Tooltip>
          </div>
        )}
      </div>

      {/* 加载早期占位：尚未出现任何可见内容时展示"正在思考"过渡 */}
      {showPlaceholder && <AgentResponsePlaceholder agentName={displayName} />}

      {/* 任务耗时摘要行：仅在过程区有内容且 turn 结束后显示（对齐 Trae） */}
      {hasProcess && !streaming && (
        <TaskSummary turn={turn} stepCount={tools.length} open={processOpen} onToggle={toggleProcess} />
      )}

      {/* 过程区：无竖线、左对齐头像列；Grid 0fr→1fr 平滑开合（UI 规范 R7） */}
      {hasProcess && (
        <Collapse open={Boolean(streaming || processOpen)} className="mt-1">
          <div className="flex flex-col items-stretch gap-[var(--msg-group-gap)]">
          {/* 组首位的上下文注入消息行（live-only）：持续显示，默认折叠可展开 */}
          {showTurnContext && <TurnContextSummary entries={turnContextEntries} />}
          {/* 过程段：todo 段（header 折叠）与普通段（含中置压缩通知独立段）按序渲染 */}
          {processSegments.map((g, gi) =>
            g.header ? (
              <TodoGroupHeader
                key={g.header.message.id}
                headerBlock={g.header}
                nodes={g.nodes}
                running={Boolean(
                  streaming &&
                    gi === processSegments.length - 1 &&
                    // TodoWrite 本身是工具调用：其消息 running（刚下达）或段内后续工具 running 都视为进行中
                    (g.header.message.toolStatus === "running" ||
                      g.nodes.some(
                        (n) =>
                          n.kind === "block" &&
                          n.block.kind === "tool" &&
                          n.block.message.toolStatus === "running",
                      )),
                )}
                renderNodes={renderNodes}
              />
            ) : (
              <Fragment key={`seg-${gi}`}>{renderNodes(g.nodes)}</Fragment>
            ),
          )}
          </div>
        </Collapse>
      )}

      {/* 组外最终回答（与头像左缘对齐）；错误回合无回答时渲染合成的错误回复。
          两种回答位置的操作行都可携带重试按钮（仅可重试错误门控下放）。 */}
      {answer && renderAnswer?.(answer, onRetry)}
      {/* 纯文本轮完成页脚：无过程区（无工具步骤/上下文注入）的轮次结束后补「已完成，用时 N」，
          对齐 dsh 每轮 turnProcess 完成态；有过程区的轮次由 TaskSummary 承担耗时展示。 */}
      {!streaming && !hasProcess && answer && (
        <div className="px-2 text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
          {duration ? `已完成，用时 ${duration}` : "已完成"}
          {hitText && ` · ${hitText}`}
        </div>
      )}
      {errorReply && (
        <MessageItem
          key={errorReply.id}
          message={errorReply}
          isLast={false}
          isLoading={false}
          hideAvatar
          senderFallback={displayName}
          onRetry={onRetry}
          onContinue={errorText?.recoverable === "continue" ? onContinue : undefined}
          belowContent={
            <>
              {errorText?.detail ? <ErrorDetailToggle detail={errorText.detail} /> : null}
              {tail}
            </>
          }
        />
      )}
      {/* 轮尾兜底：无回答且无错误回复时独立渲染交付卡片（对齐 dsh closing===null 仍渲染 tail） */}
      {!answer && !errorReply && tail}
    </div>
  );
}
