/**
 * 主窗口管家视图：总管家对话 + Canvas。
 *
 * 第二版语义（对齐原型 `butler-workbench-v2-prototype.html`）：
 * - 「管家工作台」是 Canvas 的常驻标签页（最近会话 + 产物），不再占独立右栏；
 * - 点工作台里的会话 → 在同一个 Canvas 里开 chat 标签（`{sessionId}` 绑定，
 *   复用 CanvasChatView），主区总管家对话不被替换；
 * - 点产物 → 在同一个 Canvas 里开文件预览标签（复用 Canvas 文件预览）。
 *
 * 本组件只负责「进入视图即确保工作台标签存在/激活」与对话区外壳；产物与会话
 * 的打开动作都在 `butlerStore`（`ensureWorkbenchTab` / `openSessionInCanvas`）。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { PanelTop, Settings } from "lucide-react";

import { CanvasView } from "../canvas/CanvasView";
import { BUTLER_WORKBENCH_ID, useButlerStore } from "../../store/butlerStore";
import { CANVAS_SCOPE_BUTLER, useCanvasStore } from "../../store/canvasStore";
import { useChatStore } from "../../store/chatStore";
import { useOverlayStore } from "../../store/overlayStore";
import { ButlerConversation } from "./ButlerConversation";
import { ButlerAvatar } from "./ButlerAvatar";
import { ButlerSettingsModal } from "./ButlerSettingsModal";
import { Tooltip } from "../common/Tooltip";

/** 管家对话区保留宽度：Canvas 展开时对话不被压到最小宽以下（比全局最小值更宽松）。 */
const CHAT_AREA_RESERVED = 460;
/** UX 报告 V11：窄内容区对话区让步后的最小宽（960px 三栏共存时中栏输入区仍可用）。 */
const CHAT_AREA_MIN = 360;
/** 工作台最小可读宽（低于该值三栏失去意义，对话区独占）。 */
const CANVAS_AREA_MIN = 280;

export function ButlerChatView() {
  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const settings = useButlerStore((s) => s.settings);
  const running = useChatStore((s) => s.runningSessions);
  // 只认管家作用域的开合态：首帧作用域可能尚未切换到位，此时按关闭处理，
  // 避免闪现其它视图的 Canvas（评审 S1）。
  const isCanvasOpen = useCanvasStore((s) => s.scope === CANVAS_SCOPE_BUTLER && s.isOpen);
  // 对话所在位置：page（本视图内）/ float（浮窗）/ pill（胶囊）。
  const overlayMode = useOverlayStore((s) => s.mode);
  const floatOut = useOverlayStore((s) => s.floatOut);
  // Canvas 默认宽度 480：管家对话是主视区，先保对话可读性；可用上限按
  // 「内容区实测宽 - 对话区保留宽」钳制（UX 报告 V11：基准从整窗宽改为
  // 去侧栏后的 shellWidth——原 viewportWidth 基准在 960px 视口下高估可用
  // 空间约 280px，三栏溢出挤压中栏输入区）。对话区保留宽在窄内容区自动
  // 让步：min(460, max(360, shellWidth - 280))，960px 下为 400，对话与
  // 工作台各自保住可用最小宽。首帧 shellWidth 未测得时按标准保留宽处理。
  const [canvasWidth, setCanvasWidth] = useState(480);
  const [viewportWidth, setViewportWidth] = useState(() => window.innerWidth);
  // 内容区实测宽度（去掉侧边栏后的可用宽度）；浮出时 Canvas 以此为宽。
  const shellRef = useRef<HTMLDivElement>(null);
  const [shellWidth, setShellWidth] = useState(0);
  const reservedWidth =
    shellWidth > 0
      ? Math.min(CHAT_AREA_RESERVED, Math.max(CHAT_AREA_MIN, shellWidth - CANVAS_AREA_MIN))
      : CHAT_AREA_RESERVED;
  const canvasMaxWidth = Math.max(CANVAS_AREA_MIN, (shellWidth || viewportWidth - 300) - reservedWidth);
  const canvasEffectiveWidth = Math.min(canvasWidth, canvasMaxWidth);
  // 对话浮出后本页对话区整体消失，Canvas 占满内容区。
  const floating = overlayMode !== "page";
  useEffect(() => {
    const el = shellRef.current;
    if (!el) return;
    setShellWidth(el.clientWidth);
    const ro = new ResizeObserver(() => setShellWidth(el.clientWidth));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const isRunning = useMemo(
    () => (butlerSessionId ? running.includes(butlerSessionId) : false),
    [butlerSessionId, running],
  );

  // 进入管家视图：先切到管家作用域（Canvas 按视图彻底隔离，评审 S1），再确保
  // 「管家工作台」标签存在并激活。已有时只切换激活，不重建（保留本视图内已打开的标签）。
  useEffect(() => {
    useCanvasStore.getState().setScope(CANVAS_SCOPE_BUTLER);
    useButlerStore.getState().ensureWorkbenchTab();
    // 主窗口不经过悬浮窗壳，设置需在此自行拉取（kill switch 横幅与设置模态窗共用）。
    void useButlerStore.getState().loadSettings();
    // 离开管家视图：只收起本视图作用域内的「管家工作台」标签。作用域已隔离，
    // 无需再判断「是否没有其他标签」来补 setIsOpen——那只会在视图间互相污染（评审 S2）。
    return () => {
      useCanvasStore.getState().closeArtifact(BUTLER_WORKBENCH_ID);
    };
  }, []);

  const [settingsOpen, setSettingsOpen] = useState(false);

  return (
    <div ref={shellRef} className="flex h-full min-h-0">
      {/* 对话浮出后，本视图的对话区域整体消失（收回入口在浮窗标题栏），
          Canvas 向左自然展开占满 */}
      {!floating ? (
      <motion.div
        key="butler-page"
        initial={{ opacity: 0, x: -12 }}
        animate={{ opacity: 1, x: 0 }}
        transition={{ type: "spring", stiffness: 300, damping: 30 }}
        className="flex min-w-0 flex-1 flex-col"
        style={{ minWidth: reservedWidth }}
      >
        {/* 标题条：管家徽标 + 状态 + 工作台入口（Canvas 被收起时可重新唤起） */}
        <div className="flex h-11 shrink-0 items-center gap-2 border-b border-[var(--color-border-default)] px-4">
          <ButlerAvatar className="size-6" iconClassName="size-3.5 text-white" />
          <span className="text-14 font-semibold tracking-wide text-[var(--color-text-primary)]">
            管家
          </span>
          <span
            className={`flex items-center gap-1.5 rounded-full px-2 py-0.5 text-10 ${
              isRunning
                ? "bg-[var(--color-accent)] text-white"
                : "bg-[var(--color-bg-tertiary)] text-[var(--color-text-secondary)]"
            }`}
          >
            <span
              className={`size-1.5 rounded-full ${
                isRunning ? "animate-pulse bg-white/90" : "bg-[var(--color-text-tertiary)]"
              }`}
            />
            {isRunning ? "思考中" : "待命"}
          </span>
          <div className="ml-auto flex items-center gap-2">
            {/* 管家设置（注意力 / 成本预算 / 一次性授权） */}
            <Tooltip content="管家设置" side="top">
              <button
                type="button"
                className="flex size-6 items-center justify-center rounded text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                aria-label="管家设置"
                onClick={() => setSettingsOpen(true)}
              >
                <Settings size={14} strokeWidth={1.6} />
              </button>
            </Tooltip>
            {/* 对话位置：悬浮到浮窗（收回由浮窗标题栏的按钮完成） */}
            <Tooltip content="悬浮对话面板" side="top">
              <button
                type="button"
                className="flex size-6 items-center justify-center rounded text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                aria-label="悬浮对话面板"
                onClick={floatOut}
              >
                <PanelTop size={14} strokeWidth={1.6} />
              </button>
            </Tooltip>
            {!isCanvasOpen ? (
              <button
                type="button"
                className="rounded px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                onClick={() => useButlerStore.getState().ensureWorkbenchTab()}
              >
                ‹ 工作台
              </button>
            ) : null}
          </div>
        </div>

        {/* kill switch 生效横幅（总管家自主行动已暂停） */}
        {settings?.kill_switch ? (
          <div className="shrink-0 bg-[var(--color-warning)] px-2.5 py-1 text-center text-11 text-white">
            管家已暂停：不派发信件、不心跳、不代批（worker 会话不受影响）
          </div>
        ) : null}

        <ButlerConversation />
      </motion.div>
      ) : null}

      {/* Canvas：工作台、worker 会话、产物预览共用同一个标签容器；
          对话浮出时本页让位，Canvas 占满整个内容区（宽度过渡，不闪现） */}
      {/* AnimatePresence 包住 Canvas，使关闭时 exit 生效（ADR-015 D4） */}
      <AnimatePresence>
        {isCanvasOpen ? (
          <CanvasView
            width={floating ? (shellWidth || viewportWidth - 300) : canvasEffectiveWidth}
            setWidth={setCanvasWidth}
            maxWidth={floating ? Math.max(CANVAS_AREA_MIN, shellWidth || viewportWidth - 300) : canvasMaxWidth}
            className="transition-[width] duration-[var(--duration-slow)] ease-[var(--ease-out)]"
          />
        ) : null}
      </AnimatePresence>

      {/* 管家设置模态窗（与悬浮窗共用同一组件） */}
      <ButlerSettingsModal isOpen={settingsOpen} onClose={() => setSettingsOpen(false)} />
    </div>
  );
}
