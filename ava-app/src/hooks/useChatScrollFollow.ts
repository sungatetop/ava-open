import { createContext, useCallback, useLayoutEffect, useRef, useState, type RefObject } from "react";

/** 消息流条目的最小契约：跟随逻辑只关心 id 与 role，不绑定具体消息类型。 */
export interface ChatScrollFollowMessage {
  id: string;
  role: string;
}

/** 距底阈值（px）：≤ 该值视为贴底，对齐 dsh `FOLLOW_THRESHOLD`（原实现为 120px，过宽导致小幅上滑仍被判定贴底）。 */
const FOLLOW_THRESHOLD = 24;
/** 平滑回底的最长等待：`scrollend` 缺失时的兜底清除窗口。 */
const SMOOTH_SETTLE_MS = 600;

/** 会改变滚动位置的按键；其余按键（输入、Tab 等）不算读取意图。 */
const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);
/** 上翻类按键：命中即判定读者正在离底。 */
const UPWARD_KEYS = new Set(["ArrowUp", "PageUp", "Home"]);

export interface ChatScrollFollow {
  /** 消息滚动容器（必须挂在 overflow-y-auto 元素上）。 */
  scrollRef: RefObject<HTMLDivElement | null>;
  /** 内容列（滚动容器的直接子内容块）：用 callback ref 挂载，尺寸变化由 ResizeObserver 观测。 */
  contentRef: (node: HTMLDivElement | null) => void;
  /** 是否贴底：驱动「回到底部」chip 显隐。 */
  atBottom: boolean;
  /** 离底期间新增的回复条数（同一条流式回复只计一次）。 */
  unseen: number;
  /** 显式回到底部：默认平滑（用户手势会被 interrupt 打断），reduced-motion 下降级为瞬时。 */
  jumpToBottom: (behavior?: "instant" | "smooth") => void;
  /** 读者显式手势解除贴底跟随：展开折叠段前调用，避免 RO 钉底把展开内容顶出视口。 */
  releaseFollow: () => void;
}

export interface ChatScrollFollowInput {
  /** 消息流：仅用于识别「自己发言」与「离底期间新增回复」，不驱动滚动。 */
  messages: ReadonlyArray<ChatScrollFollowMessage>;
  /** 会话 id：切换时瞬时贴底并清零未读。 */
  sessionId: string | null;
  /** 未处理审批数：视为新内容参与未读计数。 */
  pendingApprovals: number;
  /** 贴底阈值覆盖（默认 24px）。 */
  threshold?: number;
}

/** 是否偏好减弱动效（模块内共用；scrollIntoView 等程序化滚动据此选 instant/smooth）。 */
export function prefersReducedMotion(): boolean {
  return typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 消息区滚动跟随控制器（对标 dsh `ScrollFollow` + `ChatReading`）。
 *
 * 核心约定：**跟随意图是唯一权威**，只由读者手势或显式动作改变；几何距离仅用于
 * 「重新贴底」的再入判定。程序化滚动造成的位移一律不计入读者移动——这正是原实现
 * `isNearBottom` 几何自反馈（自己滚下去→判定贴底→继续跟随）的修复点。
 *
 * 内容增长的跟随由 ResizeObserver 驱动并瞬时写入 `scrollTop`（每帧至多一次），
 * 不再对每个流式增量调用 `scrollIntoView({behavior:"smooth"})`（原实现会无限重启
 * 平滑动画，把视口黏在底部）。
 */
export function useChatScrollFollow({
  messages,
  sessionId,
  pendingApprovals,
  threshold = FOLLOW_THRESHOLD,
}: ChatScrollFollowInput): ChatScrollFollow {
  const scrollElRef = useRef<HTMLDivElement | null>(null);
  const contentElRef = useRef<HTMLDivElement | null>(null);
  const observerRef = useRef<ResizeObserver | null>(null);

  /** callback ref：内容列可能在条件分支中延迟挂载（首次同步/空态），挂上即开始观测。 */
  const contentRef = useCallback((node: HTMLDivElement | null) => {
    const observer = observerRef.current;
    const prev = contentElRef.current;
    if (prev && prev !== node) observer?.unobserve(prev);
    contentElRef.current = node;
    if (node && observer) observer.observe(node);
  }, []);

  /** 跟随意图（滚动热路径只读 ref，避免每帧 setState）。 */
  const followRef = useRef(true);
  /** 正在进行我们自己发起的平滑滚动：期间收到的 scroll 事件不代表读者移动。 */
  const animatingRef = useRef(false);
  const settleTimerRef = useRef<number | null>(null);
  /** 会话切换锚定门控（P0-2）：切换分支置位，期间屏蔽 onScroll 几何释放与 RO
   *  写底；消息首次非空后写底并 rAF×2 解除。防巨树挂载期非读者 scroll 误释放
   *  follow（历史会话刷新后停在半空而非贴底的根因）。 */
  const anchorPendingRef = useRef(false);
  const anchorRafRef = useRef<number | null>(null);

  const [atBottom, setAtBottom] = useState(true);
  const [unseen, setUnseen] = useState(0);

  const distanceToBottom = useCallback((el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight, []);

  const writeBottom = useCallback((el: HTMLElement) => {
    const top = el.scrollHeight - el.clientHeight;
    if (el.scrollTop !== top) el.scrollTop = top;
  }, []);

  /** 提交跟随意图：贴底即清零未读。 */
  const setFollow = useCallback((next: boolean) => {
    if (followRef.current === next) return;
    followRef.current = next;
    setAtBottom(next);
    if (next) setUnseen(0);
  }, []);

  const clearSettleTimer = useCallback(() => {
    if (settleTimerRef.current !== null) {
      window.clearTimeout(settleTimerRef.current);
      settleTimerRef.current = null;
    }
  }, []);

  /** 读者手势：立即停止在飞的平滑动画（原位落定），后续位移如实计入读者移动。 */
  const interrupt = useCallback(() => {
    const el = scrollElRef.current;
    if (!el || !animatingRef.current) return;
    animatingRef.current = false;
    clearSettleTimer();
    el.scrollTo({ top: el.scrollTop, behavior: "instant" });
  }, [clearSettleTimer]);

  const jumpToBottom = useCallback(
    (behavior: "instant" | "smooth" = "smooth") => {
      const el = scrollElRef.current;
      setFollow(true);
      setUnseen(0);
      if (!el) return;
      if (behavior === "instant" || prefersReducedMotion()) {
        animatingRef.current = false;
        clearSettleTimer();
        writeBottom(el);
        return;
      }
      animatingRef.current = true;
      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
      clearSettleTimer();
      settleTimerRef.current = window.setTimeout(() => {
        settleTimerRef.current = null;
        if (!animatingRef.current) return;
        animatingRef.current = false;
        if (followRef.current) writeBottom(el);
      }, SMOOTH_SETTLE_MS);
    },
    [clearSettleTimer, setFollow, writeBottom],
  );

  // ── 手势意图 + 滚动采样 ──
  useLayoutEffect(() => {
    const el = scrollElRef.current;
    if (!el) return;

    const onScroll = () => {
      // 锚定门控期间：初始锚定的程序化滚动与挂载期布局位移一律忽略（P0-2）。
      if (anchorPendingRef.current) return;
      // 我们自己发起的平滑滚动：进度不算读者移动（原实现缺失此判定，形成自反馈）。
      if (animatingRef.current) return;
      if (distanceToBottom(el) <= threshold) setFollow(true);
      else setFollow(false);
    };

    const onScrollEnd = () => {
      if (!animatingRef.current) return;
      animatingRef.current = false;
      clearSettleTimer();
      setFollow(distanceToBottom(el) <= threshold);
    };

    const onIntent = (event: Event) => {
      if (event.type === "keydown") {
        const key = (event as KeyboardEvent).key;
        if (!SCROLL_KEYS.has(key)) return;
      }
      // 任何读取手势都先打断在飞的平滑动画，避免与读者操作抢视口。
      interrupt();
      // 只有「向上/离底」方向且确有可回滚距离时才解除跟随；向下手势交给几何采样恢复。
      const upward =
        event.type === "wheel"
          ? (event as WheelEvent).deltaY < 0
          : event.type === "keydown" && UPWARD_KEYS.has((event as KeyboardEvent).key);
      if (upward && distanceToBottom(el) > threshold) setFollow(false);
    };

    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("scrollend", onScrollEnd, { passive: true });
    el.addEventListener("wheel", onIntent, { passive: true, capture: true });
    el.addEventListener("touchstart", onIntent, { passive: true, capture: true });
    el.addEventListener("pointerdown", onIntent, { passive: true, capture: true });
    el.addEventListener("keydown", onIntent, { capture: true });
    // 首次挂载即落在最新消息（历史分页/会话切换后由下面的 effect 接管）。
    writeBottom(el);
    return () => {
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("scrollend", onScrollEnd);
      el.removeEventListener("wheel", onIntent, true);
      el.removeEventListener("touchstart", onIntent, true);
      el.removeEventListener("pointerdown", onIntent, true);
      el.removeEventListener("keydown", onIntent, true);
      clearSettleTimer();
    };
  }, [clearSettleTimer, distanceToBottom, interrupt, setFollow, threshold, writeBottom]);

  // ── 尺寸变化驱动跟随（流式增长 / 图片与卡片异步撑高 / 过程区展开）──
  useLayoutEffect(() => {
    const el = scrollElRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      // 锚定门控期间由初始锚定写底接管，跳过（防挂载期抖动，P0-2）。
      if (anchorPendingRef.current || !followRef.current || animatingRef.current) return;
      // RO 回调在绘制前执行，此处写入不会产生可见跳帧。
      writeBottom(el);
    });
    observer.observe(el);
    observerRef.current = observer;
    // 内容列可能已经挂载；若晚于本次 effect 挂载，由 contentRef 回调补挂观测。
    if (contentElRef.current) observer.observe(contentElRef.current);
    return () => {
      observer.disconnect();
      observerRef.current = null;
    };
  }, [writeBottom]);

  // ── 消息流只用于「意图」判定，不驱动滚动 ──
  const lastMessageIdRef = useRef<string | null>(null);
  const firstMessageIdRef = useRef<string | null>(null);
  const prevSessionRef = useRef(sessionId);
  const prevLengthRef = useRef(0);

  useLayoutEffect(() => {
    const el = scrollElRef.current;
    const last = messages[messages.length - 1];
    const lastId = last?.id ?? null;
    const firstId = messages[0]?.id ?? null;

    // 会话切换：瞬时贴底并重置基线，同时进入「锚定门控」（P0-2）：初始锚定
    // 完成前屏蔽 onScroll 几何释放与 RO 写底——巨树挂载期浏览器会因布局/图片
    // 解码产生非读者 scroll 事件（距底 > 阈值），旧实现会立刻释放 follow，
    // 历史会话刷新后停在半空而非贴底。门控在消息首次非空后写底并 rAF×2 解除。
    if (prevSessionRef.current !== sessionId) {
      prevSessionRef.current = sessionId;
      lastMessageIdRef.current = lastId;
      firstMessageIdRef.current = firstId;
      prevLengthRef.current = messages.length;
      if (anchorRafRef.current !== null) {
        cancelAnimationFrame(anchorRafRef.current);
        anchorRafRef.current = null;
      }
      anchorPendingRef.current = true;
      setFollow(true);
      setUnseen(0);
      if (el) writeBottom(el);
      return;
    }

    // 锚定门控收口（P0-2）：切换后消息首次非空时内容列布局已稳定，强制写底
    // 一次完成初始锚定；再等两帧（吸收首波异步撑高）后解除门控，回到常规
    // 几何判定。解除前读者手势（onIntent）仍可释放 follow，此时解除后的补写
    // 自动跳过——读者意图始终优先。
    if (anchorPendingRef.current && messages.length > 0) {
      if (el) writeBottom(el);
      if (anchorRafRef.current === null) {
        anchorRafRef.current = requestAnimationFrame(() => {
          anchorRafRef.current = requestAnimationFrame(() => {
            anchorRafRef.current = null;
            anchorPendingRef.current = false;
            if (followRef.current) {
              const settled = scrollElRef.current;
              if (settled) writeBottom(settled);
            }
          });
        });
      }
    }

    const appended = lastId !== lastMessageIdRef.current;
    const prepended = firstId !== firstMessageIdRef.current;
    if (!appended && !prepended) {
      // 流式增量：id 集合未变（同一条回复在增长），不滚动、不计数（增长由 RO 跟随）。
      prevLengthRef.current = messages.length;
      return;
    }

    if (appended && last?.role === "user") {
      // 自己发言：无条件瞬时贴底（契约：发送即回到底部）。
      setFollow(true);
      setUnseen(0);
      if (el) writeBottom(el);
    } else if (appended && !followRef.current) {
      // 离底期间新增回复：按「可见回复条」计未读（工具步骤不计，避免单轮被算成几十条）。
      const fresh = prepended ? [last] : messages.slice(prevLengthRef.current);
      const replies = fresh.filter(
        (m) => m.role === "assistant" || m.role === "notice" || m.role === "system",
      ).length;
      if (replies > 0) setUnseen((n) => n + replies);
    }
    // 仅 prepend（加载更早消息）不改动未读与滚动位置，由调用方的锚点补偿处理。

    lastMessageIdRef.current = lastId;
    firstMessageIdRef.current = firstId;
    prevLengthRef.current = messages.length;
  }, [messages, sessionId, setFollow, writeBottom]);

  // 锚定门控 rAF 链的卸载清理（仅 unmount；effect 常规重跑不取消，避免流式
  // 期间反复重置把门控解除无限顺延）。
  useLayoutEffect(
    () => () => {
      if (anchorRafRef.current !== null) cancelAnimationFrame(anchorRafRef.current);
    },
    [],
  );

  // 审批卡片视为新内容：离底时参与未读计数。
  const prevApprovalsRef = useRef(pendingApprovals);
  useLayoutEffect(() => {
    const prev = prevApprovalsRef.current;
    prevApprovalsRef.current = pendingApprovals;
    if (pendingApprovals > prev && !followRef.current) setUnseen((n) => n + (pendingApprovals - prev));
  }, [pendingApprovals]);

  /** 读者显式手势（展开折叠段等）：同步解除贴底跟随，使本帧及后续的 RO 跟随
   *  直接跳过——否则「展开增高 → RO 钉底」会覆盖任何程序化滚动，展开内容被
   *  顶出视口，视觉上像点击无效。解除后由几何采样（用户滚回底部）自然恢复。 */
  const releaseFollow = useCallback(() => {
    setFollow(false);
  }, [setFollow]);

  return { scrollRef: scrollElRef, contentRef, atBottom, unseen, jumpToBottom, releaseFollow };
}

/** 滚动控制器下发通道：MessageList 提供，深层折叠控件（TurnGroup 等）消费，
 *  展开/收起前先 releaseFollow() 解除贴底跟随，避免被 RO 钉底顶出视口。 */
export const ChatScrollControlContext = createContext<{ releaseFollow: () => void } | null>(null);
