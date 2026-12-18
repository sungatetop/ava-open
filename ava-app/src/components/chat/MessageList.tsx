import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown } from "lucide-react";
import { AnimatePresence, motion, type Variants } from "framer-motion";
import { Message } from "../../types/chat";
import { MessageListSkeleton } from "./MessageListSkeleton";
import { WelcomeMessage } from "./WelcomeMessage";
import { ApprovalCard } from "../common/ApprovalCard";
import { useChatStore } from "../../store/chatStore";
import { useAppViewStore } from "../../store/appViewStore";
import type { PendingApproval } from "../../store/chatEventApplier";
import type { ApprovalReply } from "../../types/engine";
import { groupTurns } from "./worklog/util";
import { TurnItem } from "./TurnItem";
import { TurnRail } from "./TurnRail";
import { EASE_OUT } from "../../constants/motion";
import { ChatScrollControlContext, useChatScrollFollow } from "../../hooks/useChatScrollFollow";

interface MessageListProps {
  messages: Message[];
  isLoading: boolean;
  onSuggestionClick: (text: string, workspacePath?: string | null) => void;
  /** 画布内嵌聊天传入自己的审批状态（主对话用 store 的 pendingApprovals） */
  approvals?: PendingApproval[];
  onSubmitApproval?: (reply: ApprovalReply) => Promise<void>;
  /** 画布内嵌聊天传入会话 id，用于审批回填 */
  sessionId?: string;
  /** 用户消息「编辑」回调：把消息内容回填到输入框 */
  onEditMessage?: (content: string) => void;
  /** 消息「分支」回调：从该消息创建独立分支会话（仅助手消息显示，主对话接线 chatStore.forkSession） */
  onForkMessage?: (message: Message) => void;
  /** 取消一条待注入插话（queued 气泡 hover X 按钮） */
  onCancelSteering?: (sessionId: string, msgId: string, itemId: string) => void;
  /** 编辑一条待注入插话文本（queued 气泡内联编辑保存回调） */
  onEditSteering?: (sessionId: string, msgId: string, itemId: string, text: string) => void;
  /** 重试当前回合回调（主对话接线 chatStore.retrySession）：仅末轮以可重试错误收尾
   *  且空闲时下放（对齐 dsh manual continuation），错误回合合成的错误回复气泡在其
   *  操作行渲染重试按钮。 */
  onRetry?: () => void;
  /** 上下文超限错误回合「继续」回调（与 onRetry 同门控下放到错误回复气泡操作行）。 */
  onContinue?: () => void;
}

/** 消息流入场编排：轮次容器 stagger 错峰（同时挂载的历史轮/首屏），流式增量轮单独淡入上移。
 *  仅动 transform/opacity；reduced-motion 由 <MotionConfig reducedMotion="user"> 统一降级。 */
const turnListVariants: Variants = {
  hidden: {},
  visible: { transition: { staggerChildren: 0.04 } },
};

/** 在途卡 React key（ADR-018 D5）：审批卡以 `tool_call_id` 为身份，计划/目录卡用
 *  内容键；缺标识时退回下标（历史行为），避免整列重挂或同请求叠加多张卡。 */
function approvalKeyOf(approval: PendingApproval, index: number): string {
  const ev = approval.event;
  if (ev.type === "permission_required" && ev.request.tool_call_id) {
    return `approval-${ev.request.tool_call_id}`;
  }
  if (ev.type === "plan_proposed") return `plan-${ev.plan}`;
  if (ev.type === "directory_requested") return `directory-${ev.path}`;
  return `approval-${index}`;
}

export function MessageList({ messages, isLoading, onSuggestionClick, approvals, onSubmitApproval, sessionId, onEditMessage, onForkMessage, onCancelSteering, onEditSteering, onRetry, onContinue }: MessageListProps) {
  const storePendingApprovals = useChatStore((s) => s.pendingApprovals);
  const currentSessionId = useChatStore((s) => s.currentSessionId);
  const storeActiveAgent = useChatStore((s) => s.activeAgent);
  // 历史分页（对标 dsh load older）：仅主对话启用（画布内嵌自带全量加载，store 分页态不适用）。
  const canPage = sessionId === undefined;
  const hasMoreOlder = useChatStore((s) => s.hasMoreOlder);
  const loadingOlder = useChatStore((s) => s.loadingOlder);
  const isSessionLoading = useChatStore((s) => s.isSessionLoading);
  const loadOlderMessages = useChatStore((s) => s.loadOlderMessages);
  const pendingApprovals = approvals ?? storePendingApprovals;
  // 会话级智能体显示联动：仅当消息列表归属当前会话（或未显式传入 sessionId）
  // 时采用 store 的 activeAgent，避免画布内嵌聊天（独立会话）串用主会话的绑定。
  const activeAgent =
    sessionId === undefined || sessionId === currentSessionId ? storeActiveAgent : null;
  const agentName = activeAgent?.agentName;

  // 把扁平消息重组成轮次：user + 连续 tool → TurnGroup；assistant/notice → 组外 MessageItem。
  // queued 待处理消息（steerState === "queued"）不进消息流：由输入区上方 QueueDock
  // 集中渲染（可编辑 / 删除 / 排队提升为插话），避免与已落盘消息混排造成语义混淆。
  const turns = useMemo(
    () => groupTurns(messages.filter((m) => m.steerState !== "queued")),
    [messages],
  );

  // ── 滚动跟随（对标 dsh ScrollFollow）：跟随意图是唯一权威，几何仅用于「重新贴底」判定 ──
  // 内容增长由 ResizeObserver 瞬时跟随（不经 useEffect 逐增量 scrollIntoView），
  // 读者上滑即停跟随并累计未读，提供「回到底部」chip。
  const unresolvedApprovals = pendingApprovals.length;
  const { scrollRef, contentRef, atBottom, unseen, jumpToBottom, releaseFollow } = useChatScrollFollow({
    messages,
    sessionId: sessionId ?? currentSessionId ?? null,
    pendingApprovals: unresolvedApprovals,
  });
  // contentRef 是回调 ref（hook 内部管理 RO 观测挂载）；TurnRail 测量需要节点本体，
  // 组合一个稳定回调转发挂载并登记节点，供下方内容盒 RO 观测。
  const contentNodeRef = useRef<HTMLDivElement | null>(null);
  const setContentNode = useCallback(
    (node: HTMLDivElement | null) => {
      contentRef(node);
      contentNodeRef.current = node;
    },
    [contentRef],
  );
  // 下发给深层折叠控件（TurnGroup 的 todo 段/耗时摘要行）：展开属读者手势，
  // 先解除贴底跟随，避免 RO 钉底把展开内容顶出视口。
  const scrollControl = useMemo(() => ({ releaseFollow }), [releaseFollow]);

  // 「加载更早消息」滚动锚点（对标 dsh use-chat-viewport）：点击时记录几何，
  // prepend 完成后按高度差回补 scrollTop，视口停留原消息位置不跳顶。
  const olderAnchorRef = useRef<{ scrollHeight: number; scrollTop: number } | null>(null);

  const handleLoadOlder = useCallback(() => {
    const el = scrollRef.current;
    if (el) olderAnchorRef.current = { scrollHeight: el.scrollHeight, scrollTop: el.scrollTop };
    void loadOlderMessages();
  }, [loadOlderMessages, scrollRef]);

  useLayoutEffect(() => {
    const anchor = olderAnchorRef.current;
    const el = scrollRef.current;
    if (!anchor || !el || loadingOlder) return;
    olderAnchorRef.current = null;
    const delta = el.scrollHeight - anchor.scrollHeight;
    if (delta > 0) el.scrollTop = anchor.scrollTop + delta;
  }, [loadingOlder, messages, scrollRef]);

  // 近顶自动预取（P1-2，对标 dsh use-chat-viewport 距顶 ≤2 视口高自动加载下一页）：
  // 独立 scroll 监听，互斥由 loadingOlder 状态保证；预取同时登记几何锚点，
  // prepend 完成后由上方补偿逻辑回补 scrollTop，视口停留原消息位置不跳顶。
  useEffect(() => {
    if (!canPage) return;
    const el = scrollRef.current;
    if (!el) return;
    const onScroll = () => {
      const { hasMoreOlder: more, loadingOlder: busy } = useChatStore.getState();
      if (!more || busy) return;
      if (el.scrollTop <= el.clientHeight * 2) {
        olderAnchorRef.current = { scrollHeight: el.scrollHeight, scrollTop: el.scrollTop };
        void loadOlderMessages();
      }
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => el.removeEventListener("scroll", onScroll);
  }, [canPage, loadOlderMessages, scrollRef]);

  // ── 轮次导引 rail（对标 dsh TurnNavigator）：视口顶所在轮次高亮 ──
  // scroll 几何计算：距容器顶 80px 判定线以上最近的轮次容器即 active
  //（同值 setState 由 React bailout，仅在跨轮边界时重渲染）。
  const [activeTurnIndex, setActiveTurnIndex] = useState<number | null>(null);

  // 测量与滚动解耦（P1-1）：turns/DOM 变化后 rAF 批量测一次 offsetTop 缓存，
  // scroll 热路径只读缓存二分定位——不再逐 scroll 事件 querySelectorAll +
  // offsetTop 强制同步布局（长会话滚动掉帧的根因之一）。
  const turnTopsRef = useRef<Array<{ index: number; top: number }>>([]);

  const measureTurnTops = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const base = el.offsetTop;
    const tops: Array<{ index: number; top: number }> = [];
    el.querySelectorAll<HTMLElement>("[data-turn-index]").forEach((mark) => {
      tops.push({ index: Number(mark.dataset.turnIndex), top: mark.offsetTop - base });
    });
    tops.sort((a, b) => a.top - b.top);
    turnTopsRef.current = tops;
  }, [scrollRef]);

  useEffect(() => {
    if (!canPage || turns.length < 2) return;
    const el = scrollRef.current;
    if (!el) return;
    const update = () => {
      const line = el.scrollTop + 80;
      const tops = turnTopsRef.current;
      // 二分定位：top ≤ line 的最后一个轮次即 active（tops 按 top 升序缓存）。
      let current: number | null = null;
      let lo = 0;
      let hi = tops.length - 1;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (tops[mid].top <= line) {
          current = tops[mid].index;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      setActiveTurnIndex(current);
    };
    // 布局稳定后批量测量一次；尺寸变化触发缓存重测：滚动容器（窗口尺寸）+
    // 内容容器（内容增高——图片加载 / markdown 重排不改变 turns 身份，仅靠
    // 内容盒 RO 才能捕获，否则 tops 缓存过期导致高亮滞留）。turns 随每条消息
    // 变化重建，流式增长 / 加载更早引起的节距漂移也会重测。
    const raf = requestAnimationFrame(() => {
      measureTurnTops();
      update();
    });
    const ro =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(() => {
            measureTurnTops();
            update();
          });
    ro?.observe(el);
    if (contentNodeRef.current) ro?.observe(contentNodeRef.current);
    el.addEventListener("scroll", update, { passive: true });
    return () => {
      cancelAnimationFrame(raf);
      ro?.disconnect();
      el.removeEventListener("scroll", update);
    };
  }, [canPage, turns, scrollRef, setContentNode, measureTurnTops]);

  const scrollToTurn = useCallback((index: number) => {
    scrollRef.current
      ?.querySelector<HTMLElement>(`[data-turn-index="${index}"]`)
      ?.scrollIntoView({ behavior: "smooth", block: "start" });
  }, [scrollRef]);

  // 轨迹视图 → 聊天跳转：消费 appViewStore.pendingTurnJump，定位到对应轮次后清空。
  const pendingTurnJump = useAppViewStore((s) => s.pendingTurnJump);
  const clearTurnJump = useAppViewStore((s) => s.clearTurnJump);
  useEffect(() => {
    if (pendingTurnJump === null) return;
    // 目标轮次可能仍在历史分页未加载：先确保加载到该轮（loadOlder 由 MessageList
    // 的「加载更早消息」分页管理；此处若目标超出当前已加载范围，交由用户手动加载）。
    scrollToTurn(pendingTurnJump);
    clearTurnJump();
  }, [pendingTurnJump, scrollToTurn, clearTurnJump]);

  const turnRailItems = useMemo(
    () => turns.map((t) => ({ id: t.id, preview: t.user?.content ?? null })),
    [turns],
  );

  // 最新一条用户消息所在轮下标（-1 = 无）：其操作行常显，更早用户消息 hover 显隐
  // （对齐 dsh 的 user:has(~ user) 纯 CSS 规则，此处以数据计算等效实现）。
  let lastUserTurnIndex = -1;
  for (let i = turns.length - 1; i >= 0; i--) {
    if (turns[i].user) {
      lastUserTurnIndex = i;
      break;
    }
  }

  return (
    <div className="relative flex-1 min-h-0 flex flex-col theme-transition">
      <div
        ref={scrollRef}
        className="flex-1 min-h-0 overflow-y-auto px-5 lg:px-8 py-8 flex flex-col theme-transition scrollbar-hide"
      >
        <ChatScrollControlContext.Provider value={scrollControl}>
        <motion.div
          ref={setContentNode}
          className="max-w-[var(--chat-max-width)] mx-auto w-full space-y-[var(--msg-turn-gap)]"
          variants={turnListVariants}
          initial="hidden"
          animate="visible"
        >
          {/* 加载更早消息（对标 dsh .older：居中、无边框、浅灰、hover 背景、disabled 半透明） */}
          {canPage && (hasMoreOlder || loadingOlder) && (
            <div className="flex justify-center pb-2">
              <button
                type="button"
                onClick={handleLoadOlder}
                disabled={loadingOlder}
                className="rounded-md px-3 py-1 text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-60 theme-transition"
              >
                {loadingOlder ? "加载中…" : "加载更早消息"}
              </button>
            </div>
          )}

          {messages.length === 0 &&
            (canPage && isSessionLoading ? (
              // 历史拉取中（首屏分页）：消息块骨架替代欢迎页闪烁（对标 dsh loadingHistory）。
              <MessageListSkeleton />
            ) : (
              <WelcomeMessage agentName={agentName ?? "Ava"} onSuggestionClick={onSuggestionClick} />
            ))}

          {turns.map((turn, ti) => (
            <TurnItem
              key={turn.id}
              turn={turn}
              index={ti}
              isLast={ti === turns.length - 1}
              isLoading={isLoading}
              lastUserTurnIndex={lastUserTurnIndex}
              sessionId={sessionId}
              onEditMessage={onEditMessage}
              onForkMessage={onForkMessage}
              onCancelSteering={onCancelSteering}
              onEditSteering={onEditSteering}
              onRetry={onRetry}
              onContinue={onContinue}
            />
          ))}

          {pendingApprovals
            .map((p, i) => (
              <ApprovalCard
                key={approvalKeyOf(p, i)}
                event={p.event}
                sessionId={sessionId}
                onSubmit={onSubmitApproval}
              />
            ))}

          <div className="h-4 shrink-0" />
        </motion.div>
        </ChatScrollControlContext.Provider>
      </div>

      {/* 轮次导引 rail（对标 dsh TurnNavigator 简化版）：右缘刻度轨，滚动区兄弟
          节点固定右缘垂直居中，≥2 轮才渲染；点击跳转对应轮次。 */}
      {canPage && turns.length >= 2 && (
        <TurnRail items={turnRailItems} activeIndex={activeTurnIndex} onNavigate={scrollToTurn} />
      )}

      {/* 离底：悬浮「回到底部」chip（含未读计数）。锚定消息区底部（对话输入区上方），
          不随内容滚动；淡入 + 4px 上浮，出场 0.12s 更快。 */}
      <AnimatePresence>
        {!atBottom && (
          <motion.div
            key="scroll-to-bottom"
            initial={{ opacity: 0, y: 4, x: "-50%" }}
            animate={{ opacity: 1, y: 0, x: "-50%" }}
            exit={{ opacity: 0, y: 4, x: "-50%", transition: { duration: 0.12 } }}
            transition={{ duration: 0.16, ease: EASE_OUT }}
            className="absolute bottom-4 left-1/2 z-[var(--z-dropdown)]"
          >
            <button
              type="button"
              onClick={() => jumpToBottom()}
              className="flex items-center gap-1.5 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-1.5 text-12 text-[var(--color-text-secondary)] shadow-[var(--shadow-md)] transition-colors hover:text-[var(--color-text-primary)] theme-transition"
            >
              <ArrowDown size={12} />
              回到底部
              {unseen > 0 && (
                <span className="rounded-full bg-[var(--color-accent)] px-1.5 text-10 font-semibold leading-4 text-[var(--color-text-on-accent)]">
                  {unseen > 99 ? "99+" : unseen}
                </span>
              )}
            </button>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
