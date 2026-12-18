import { memo } from "react";
import { getMessageById, useChatStore } from "../../../store/chatStore";
import type { Message } from "../../../types/chat";
import { Markdown } from "../../common/Markdown";
import { MessageItem, ThinkingBlock } from "../MessageItem";
import { StepRow } from "./StepRow";

/** 过程行 seat 的块种类（TurnBlock["kind"] 原样透传；retry 走 narrative 分支，
 *  与原 TurnGroup renderBlock 的 else 分支语义一致）。 */
export type ProcessRowKind = "narrative" | "tool" | "thinking" | "retry" | "notice";

/** seat props：thinking 块由 groupTurns 合成（id = `thinking-<anchorId>`，不在 store
 *  消息索引内），文本经 props 下发；其余块只持稳定 id，消息由 Seat 自订阅。 */
type ProcessRowSeatProps = { id: string; kind: ProcessRowKind; thinking?: string };

/**
 * 过程区单行 Seat（对齐 dsh ui-chat 的 ChatNodeSeat）：
 *
 * props 只有稳定项（消息 id 与块种类），消息数据不经 props —— Seat 内部经
 * `getMessageById(id)`（store 订阅 + 模块级 id 索引）自取。父容器随流式事件
 * 重渲染时，Seat 因 memo 浅比较 bail；仅当该 id 对应的消息对象被 store 替换
 * （新身份）时 selector 输出变化，Seat 才重渲染。长过程段（数百行）每个流式
 * 事件的实际行渲染收敛到「被变更的那一行」。
 *
 * 例外：kind === "thinking" 的块是 groupTurns 合成的（id 为 `thinking-<anchorId>`，
 * 索引内不存在），故其文本经 props 直接下发，见下方分支。
 */
export const ProcessRowSeat = memo(function ProcessRowSeat({ id, kind, thinking }: ProcessRowSeatProps) {
  const message = useChatStore(() => getMessageById(id));
  if (kind === "thinking") {
    // 合成思考块（context 见 ProcessRowSeatProps）用 props 文本渲染；依赖 getMessageById
    // 查找会因索引里没有合成 id 而 return null，导致工具调用之间的中间思考整块消失。
    return (
      <div className="px-2 py-0.5">
        <ThinkingBlock thinking={thinking ?? ""} />
      </div>
    );
  }
  if (!message) return null;
  switch (kind) {
    case "tool":
      return <StepRow message={message} />;
    case "notice":
      return <MessageItem message={message} isLast={false} isLoading={false} />;
    default:
      // narrative / retry：中间叙述文本（可携带随正文保留的 thinking）。
      return <NarrativeRow message={message} />;
  }
});
ProcessRowSeat.displayName = "ProcessRowSeat";

/** 叙述块容器：px-2 对齐过程区其余行（工具/思考/耗时摘要均带 px-2 hover 内边距），
 *  避免叙述文本凸出左缘造成参差。 */
function NarrativeRow({ message }: { message: Message }) {
  return (
    <div className="px-2 text-[length:var(--wl-step-size)] leading-[1.6] text-[var(--color-text-secondary)]">
      {message.thinking && (
        <div className="mb-1">
          <ThinkingBlock thinking={message.thinking} />
        </div>
      )}
      <Markdown content={message.content} />
    </div>
  );
}
