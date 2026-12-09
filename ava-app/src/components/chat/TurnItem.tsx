import { memo } from "react";
import { motion } from "framer-motion";
import type { Message } from "../../types/chat";
import { useChatStore } from "../../store/chatStore";
import { MessageItem } from "./MessageItem";
import { DeliverablesCard } from "./DeliverablesCard";
import { ChangedFilesCard } from "./ChangedFilesCard";
import { TurnGroup } from "./worklog/TurnGroup";
import type { Turn } from "./worklog/util";
import { EASE_OUT } from "../../constants/motion";
import {
  extractPresentedFromMessages,
  mergePresentedFiles,
} from "../../utils/deliverables";

const turnItemVariants = {
  hidden: { opacity: 0, y: 6 },
  visible: { opacity: 1, y: 0, transition: { duration: 0.2, ease: EASE_OUT } },
};

interface TurnItemProps {
  turn: Turn;
  /** 轮下标（供轮次导引 rail 的 data-turn-index 定位） */
  index: number;
  /** 是否为末轮（决定流式/占位/操作行常显等门控） */
  isLast: boolean;
  isLoading: boolean;
  /** 最新一条用户消息所在轮下标（操作行常显门控） */
  lastUserTurnIndex: number;
  /** 画布内嵌聊天传入会话 id；主对话缺省回落到 store 的当前会话 */
  sessionId?: string;
  onEditMessage?: (content: string) => void;
  onForkMessage?: (message: Message) => void;
  onCancelSteering?: (sessionId: string, msgId: string, itemId: string) => void;
  onEditSteering?: (sessionId: string, msgId: string, itemId: string, text: string) => void;
  onRetry?: () => void;
  /** 上下文超限错误回合「继续」回调（门控同 onRetry：仅末轮错误且非加载中可用）。 */
  onContinue?: () => void;
}

/**
 * 单轮渲染单元（轮级 memo 边界）：
 *
 * 轮对象由 util.groupTurns 的身份复用缓存保证「未变更的轮引用不变」，此处 memo
 * 浅比较即可让这些轮整棵 bail —— 长会话流式时（数十轮 / 数百块）每个事件只
 * 重新协调真正变化的那一轮，而不是整棵消息子树。为此：
 * - 轮域交付数据（turnDeliverables[turn.id]）改为本组件内自订阅，不经 props，
 *   避免其变更击穿所有轮的 memo；
 * - 会话 id 缺省时也在此自取，避免父层 currentSessionId 变化击穿 memo。
 */
function TurnItemImpl({
  turn,
  index,
  isLast,
  isLoading,
  lastUserTurnIndex,
  sessionId,
  onEditMessage,
  onForkMessage,
  onCancelSteering,
  onEditSteering,
  onRetry,
  onContinue,
}: TurnItemProps) {
  const storeSessionId = useChatStore((s) => s.currentSessionId);
  // 逐轮订阅交付登记：只有本轮登记变更时本组件重渲染（其他轮的登记不影响）。
  const turnDeliverable = useChatStore((s) => s.turnDeliverables[turn.id]);
  // 逐轮订阅改动文件登记（workspace_changes → summary seq）：同上，轮域隔离。
  const changesSeq = useChatStore((s) => s.changesByTurn[turn.id]);
  const effectiveSessionId = sessionId ?? storeSessionId ?? "";
  // 逐轮身份（轮级绑定）：优先该轮用户消息落盘/发送时定格的应答智能体名，
  // 历史不随后续切换回写。无标记（旧数据）时回退主智能体 "Ava" 而非会话
  // 当前可变绑定——保证切换智能体后已回复的历史轮头部绝不被整体重贴标签。
  const turnAgentName = turn.user?.agentName ?? "Ava";

  // 无 user 前缀的独立消息（notice / 独立 assistant）直接渲染；
  // 包裹层统一携带 data-turn-index 供轮次导引 rail 定位/跳转。
  if (!turn.user && turn.blocks.length === 0 && turn.answer) {
    return (
      <motion.div key={turn.id} data-turn-index={index} variants={turnItemVariants} className="space-y-[var(--msg-intra-gap)]">
        <MessageItem
          message={turn.answer}
          isLast={false}
          isLoading={isLoading && isLast && turn.answer.pending === true}
          senderFallback={turnAgentName}
          onEditMessage={onEditMessage}
          onForkMessage={onForkMessage}
          actionsReveal={isLast ? "always" : "hover"}
        />
      </motion.div>
    );
  }

  const toolMessages = turn.blocks.filter((b) => b.kind === "tool").map((b) => b.message);
  // 交付数据按轮域门控（对齐 dsh：deliverables 是轮域数据，不随新回合流式消失）：
  // 仅仍在流式的那一轮隐藏（工具结果未收敛，重放推导不可靠；以 isLoading
  // 为参照但收敛到轮级）；已完成轮的卡片在新回合流式期间保持显示。
  // 仅末轮可处于流式：pending 是投影期合成的思考-only 回答标记，被中断的历史轮
  // 会永久保留 pending，若按全局 isLoading 判定，新回合（继续）运行期间旧轮会被
  // 重新当成流式展开并显示「正在思考…」。轮级作用域收敛到末轮。
  const turnStreaming = isLoading && isLast;
  // 显式交付：live 事件坐标 ∪ Present 工具结果重放推导（同路径 live 为准）。
  // 交付卡片只显示 Present 结果（对齐 dsh：文件编辑不进 tail 卡片，保持为过程区的
  // 普通工具行），过程中的临时文件/中间产物不列示。
  const turnPresentedFiles = mergePresentedFiles(
    turnDeliverable?.presented ?? [],
    turnStreaming ? [] : extractPresentedFromMessages(toolMessages),
  );
  // 本轮交付卡片（轮结束呈现）：挂到收尾回答操作行上方
  // （对齐 dsh turn-tail：tail 在动作行之上）；空行集时卡片自行隐藏。
  const deliverablesNode = !turnStreaming ? (
    <DeliverablesCard presented={turnPresentedFiles} />
  ) : null;
  // 本轮改动文件卡片（workspace_changes 事件驱动）：与交付卡片并列轮尾；
  // 流式轮隐藏，seq 未登记（事件未到 / 历史回读）时卡片自行不渲染。
  const changedFilesNode = !turnStreaming && changesSeq != null ? (
    <ChangedFilesCard sessionId={effectiveSessionId} seq={changesSeq} />
  ) : null;
  // 轮尾两卡组合节点：同时供回答下方（belowContent）与错误/无回答轮的
  // TurnGroup tail 使用（与 deliverablesNode 原挂载点一致）。
  const tailNode = (
    <>
      {deliverablesNode}
      {changedFilesNode}
    </>
  );
  // 压缩通知按真实时序位分流渲染：afterBlocks === 0（user 之后、过程区之前，
  // 落盘/live 插入位置即此）在顶层渲染；> 0（轮内工具步骤之间）传入 TurnGroup
  // 按位插入过程区（独立行 + 折叠豁免），对齐 dsh 压缩节点锚定真实 seq 的语义。
  const isCompactCommandTurn = turn.user?.content.trim() === "/compact";
  // 空轮（仅 user + 压缩终态，无任何 Agent 内容）跳过空组避免悬空头像头；
  // /compact 命令轮（user + 分隔线，压缩不产生 Agent 内容）同理不建组。
  const hasTurnBody =
    turn.blocks.length > 0 || Boolean(turn.answer) || (Boolean(turn.user) && !isCompactCommandTurn);
  // 重试按钮门控（对齐 dsh manual continuation）：仅末轮以可重试错误收尾 +
  // 空闲态下放；已成功完成的回合没有重试入口（另起一条线走「从这条消息创建新分支」）。
  // 错误回合合成的错误回复气泡与回答共用该回调；后端预检二次校验。
  const lastTurnRetriable =
    !turn.answer &&
    turn.blocks.some((b) => b.kind === "tool" && b.message.retriable && b.message.toolStatus === "error");
  const retryCallback = onRetry && isLast && lastTurnRetriable && !isLoading ? onRetry : undefined;
  // 「继续」与重试同门控：仅末轮可恢复错误且非加载中；TurnGroup 内再按错误归类
  // （recoverable=continue，即上下文超限类）决定是否渲染按钮。
  const continueCallback = onContinue && isLast && lastTurnRetriable && !isLoading ? onContinue : undefined;
  return (
    <motion.div key={turn.id} data-turn-index={index} variants={turnItemVariants} className="space-y-[var(--msg-intra-gap)]">
      {/* 用户消息独立渲染（右对齐气泡）；queued 待处理消息已在 MessageList 入口过滤，
          由输入区上方 QueueDock 集中渲染。 */}
      {turn.user && (
        <MessageItem
          message={turn.user}
          isLast={false}
          isLoading={false}
          actionsReveal={index === lastUserTurnIndex ? "always" : "hover"}
          onEditMessage={onEditMessage}
          onForkMessage={onForkMessage}
          onCancelSteering={
            turn.user.steerItemId && onCancelSteering
              ? () => onCancelSteering(effectiveSessionId, turn.user!.id, turn.user!.steerItemId!)
              : undefined
          }
          onEditSteering={
            turn.user.steerItemId && onEditSteering
              ? (text) => onEditSteering(effectiveSessionId, turn.user!.id, turn.user!.steerItemId!, text)
              : undefined
          }
        />
      )}
      {/* 工具步骤 + 组外回答；加载早期（尚无任何可见内容）时展示"正在思考"占位。
          空轮（仅 user + 压缩终态，无任何 Agent 内容）跳过空组避免悬空头像头。 */}
      {(hasTurnBody || (isLoading && isLast)) && (
        <TurnGroup
          turn={turn}
          agentName={turnAgentName}
          onRetry={retryCallback}
          onContinue={continueCallback}
          tail={tailNode}
          streaming={turnStreaming}
          showPlaceholder={
            // 仅末位 turn 允许占位：历史悬空轮（仅 user 无响应，如会话中断遗留）
            // 不满足占位语义，否则 isLoading 时会出现多个「正在思考」占位符。
            isLoading && isLast && turn.blocks.length === 0 && !turn.answer
          }
          renderAnswer={(m, onRetryInner) => (
            <MessageItem
              key={m.id}
              message={m}
              isLast={false}
              isLoading={isLoading && isLast && m.pending === true}
              hideAvatar
              senderFallback={turnAgentName}
              onEditMessage={onEditMessage}
              onForkMessage={onForkMessage}
              actionsReveal={isLast ? "always" : "hover"}
              onRetry={onRetryInner}
              belowContent={tailNode}
            />
          )}
        />
      )}
    </motion.div>
  );
}

/**
 * 轮级 memo：轮对象由 util.groupTurns 的身份复用缓存保证「未变更的轮引用不变」，
 * 默认浅比较即可让这些轮整棵 bail（未变轮不重渲染）。
 */
export const TurnItem = memo(TurnItemImpl);
TurnItem.displayName = "TurnItem";
