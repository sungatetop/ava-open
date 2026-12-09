import type { Message } from "../../../types/chat";
import { subagentLabel } from "../../../constants/toolNames";
import { MessageItem } from "../MessageItem";
import { StepRow } from "./StepRow";

/** 把 token 数格式化为人类可读（如 1234 → "1.2k"）。 */
function formatTokens(n: number): string {
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  return String(n);
}

interface SubAgentBranchProps {
  message: Message;
}

/** 子 Agent 分支体（无独立折叠头）：展开/收起由上层 StepRow 步骤行统一控制，
 *  避免双层折叠。嵌套历史与主会话同构（Message[]），渲染直接复用主渲染器
 *  （工具行走 StepRow、思考行走 ThinkingBlock、对话行走 MessageItem），
 *  与主干时间线零漂移，仅整体缩进。 */
export function SubAgentBranch({ message }: SubAgentBranchProps) {
  const sub = message.subagent;
  if (!sub) return null;

  const running = message.toolStatus === "running";
  const history = sub.history || [];
  const progress = sub.progress;

  // 工具结果（子智能体最终产出）→ 按主干 assistant 消息样式并入流尾；
  // reload 路径 sidechain 尾部已含同一段汇报文本（仅首尾空白可能有差异），
  // live 路径末条叙述差值行也含该段——trim 相等或包含均视为重复，
  // 避免同一段文本渲染两遍。
  const result = sub.result;
  const tail = history[history.length - 1];
  const resultDuplicated =
    result !== undefined &&
    tail?.role === "assistant" &&
    (tail.content.trim() === result.trim() || tail.content.includes(result.trim()));
  const resultMessage: Message | null =
    result && !resultDuplicated
      ? {
          id: `${message.id || "sub"}-result`,
          role: "assistant",
          content: result,
          timestamp: message.timestamp,
        }
      : null;

  return (
    <div className="mt-0.5 mb-1 ml-3 flex flex-col gap-0 border-l-2 border-[var(--color-border-default)] py-0.5 pl-3">
      {/* 流式实时状态（running-only，完成后消失）：工具计数/用量摘要。
          思考快照不在此重复展示——thought 已由 live history 的 assistant 叙述行承载。 */}
      {running && progress && progress.tool_count > 0 && (
        <div className="px-2 text-[length:var(--wl-meta-size)] text-[var(--color-text-quaternary)]">
          已调用 {progress.tool_count} 个工具
          {progress.tokens > 0 ? ` · ~${formatTokens(progress.tokens)} tokens` : ""}
        </div>
      )}

      {/* 嵌套消息流（渲染器与主时间线完全同源）。
          live 过程行（role=tool 无 toolName，旧数据形如「调用 X」）按原文灰行兜底展示。 */}
      {history.map((m, i) =>
        m.role === "tool" && !m.toolName ? (
          <div
            key={m.id || `h-${i}`}
            className="whitespace-pre-wrap break-words px-2 py-0.5 text-[length:var(--wl-sub-size)] text-[var(--color-text-secondary)]"
          >
            {m.content}
          </div>
        ) : m.role === "tool" ? (
          <StepRow key={m.id || `h-${i}`} message={m} />
        ) : (
          <MessageItem
            key={m.id || `h-${i}`}
            message={m}
            isLast={false}
            isLoading={false}
            hideAvatar
            hideActions
            senderFallback={subagentLabel(sub.label || "subagent")}
          />
        ),
      )}
      {resultMessage && (
        <MessageItem
          key={resultMessage.id}
          message={resultMessage}
          isLast={false}
          isLoading={false}
          hideAvatar
          hideActions
          senderFallback={subagentLabel(sub.label || "subagent")}
        />
      )}

      {history.length === 0 && !sub.result && (
        <div className="px-2 py-1 text-center text-[length:var(--wl-sub-size)] text-[var(--color-text-tertiary)]">
          暂无输出
        </div>
      )}
    </div>
  );
}
