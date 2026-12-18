import { useCallback, useEffect, useRef, useState } from "react";
import { AnimatePresence } from "framer-motion";
import { AlertCircle } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { ChatHeader } from "./ChatHeader";
import { MessageList } from "./MessageList";
import { QueueDock } from "./QueueDock";
import { MessageInput } from "./MessageInput";
import { CanvasView } from "../canvas/CanvasView";
import { openWorkPanelTab } from "./workpanel/WorkPanelArtifact";
import { GoalBar } from "../goal/GoalBar";
import { QuestionPopover } from "../common/QuestionPopover";
import { CANVAS_SCOPE_CHAT, useCanvasStore } from "../../store/canvasStore";
import { useChatStore } from "../../store/chatStore";
import { useModelCatalogStore } from "../../store/modelCatalogStore";
import { useDraftPersistence } from "../../hooks/useDraftPersistence";
import { ConnectModelStep } from "../onboarding/ConnectModelStep";
import { startFirstChat } from "../onboarding/startFirstChat";
import { CHAT_AREA_MIN_WIDTH } from "../../constants/layout";
import { Workspace } from "../../api/workspaces";
import type { Attachment, Message } from "../../types/chat";
import type { MentionData } from "../../utils/mentionConstants";

interface ChatViewProps {
  canvasWidth: number;
  setCanvasWidth: (width: number) => void;
}

/** 聚焦对话输入区并把光标移到末尾。内容可编辑容器的 value 是经 useEffect 重写
 *  innerHTML 同步的，重写会把选区清掉（光标回到开头），故分多个时点重复落位，
 *  以最后一次（重写之后）为准。 */
function focusComposerAtEnd(): void {
  const place = () => {
    const el = document.querySelector<HTMLElement>(".mention-editor");
    if (!el) return;
    el.focus();
    const range = document.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    const sel = window.getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
  };
  requestAnimationFrame(place);
  window.setTimeout(place, 0);
  window.setTimeout(place, 60);
}

export function ChatView({ canvasWidth, setCanvasWidth }: ChatViewProps) {
  // 逐字段 selector 订阅：裸解构整个 store 会让 ChatView（含 MessageList 全量子树）
  // 在任意字段变更（甚至 setState 同值）时整树重渲染，实测任意一次 store 变更都会
  // 产生约 60ms 长任务。改用 useShallow 逐项比较后，只有真正相关的字段变化才重渲染。
  const {
    messages,
    isLoading,
    compacting,
    sendMessage,
    failedSend,
    clearFailedSend,
    sendInWorkspace,
    stopTask,
    workspaces,
    currentWorkspaceId,
    setCurrentWorkspace,
    createNewSession,
    switchSession,
    activeQuestion,
    cancelSteering,
    editSteering,
    steerNow,
    currentSessionId,
    forkSession,
    retrySession,
    selectedModel,
    setSelectedModel,
    changesByTurn,
    initError,
    initChat,
  } = useChatStore(
    useShallow((s) => ({
      messages: s.messages,
      isLoading: s.isLoading,
      compacting: s.compacting,
      sendMessage: s.sendMessage,
      failedSend: s.failedSend,
      clearFailedSend: s.clearFailedSend,
      sendInWorkspace: s.sendInWorkspace,
      stopTask: s.stopTask,
      workspaces: s.workspaces,
      currentWorkspaceId: s.currentWorkspaceId,
      setCurrentWorkspace: s.setCurrentWorkspace,
      createNewSession: s.createNewSession,
      switchSession: s.switchSession,
      activeQuestion: s.activeQuestion,
      cancelSteering: s.cancelSteering,
      editSteering: s.editSteering,
      steerNow: s.steerNow,
      currentSessionId: s.currentSessionId,
      forkSession: s.forkSession,
      retrySession: s.retrySession,
      selectedModel: s.selectedModel,
      setSelectedModel: s.setSelectedModel,
      changesByTurn: s.changesByTurn,
      initError: s.initError,
      initChat: s.initChat,
    })),
  );
  // Canvas 按视图彻底隔离（评审 S1）：挂载即切到对话作用域，此后所有读写都落在
  // 对话自己的标签集合与开合态上；其它视图的标签不会出现在对话画布，反之亦然。
  // 该 effect 必须排在下面的 todo 自动展开之前，保证 openWorkPanelTab 落在对话作用域。
  useEffect(() => {
    useCanvasStore.getState().setScope(CANVAS_SCOPE_CHAT);
  }, []);
  const isOpen = useCanvasStore((s) => (s.scope === CANVAS_SCOPE_CHAT ? s.isOpen : false));
  const toggleCanvas = useCanvasStore((s) => s.toggleCanvas);
  const todos = useChatStore((s) => s.todos);
  // 出现 todo / 新建 todo 时把工作面板作为 Canvas 标签自动展开；
  // 仅状态变更（同一批 todo 推进）不抢占当前前台标签。
  const knownTodos = useRef<Set<string>>(new Set());
  useEffect(() => {
    if (todos.length === 0) {
      knownTodos.current = new Set();
      return;
    }
    const keys = new Set(todos.map((t) => t.content));
    const created = [...keys].some((k) => !knownTodos.current.has(k));
    knownTodos.current = keys;
    if (created) openWorkPanelTab();
  }, [todos]);
  // 文件产出型轮次完成后自动展开 Canvas 并显示工作区文件树（C-2）：与 todo 自动
  // 展开同一触发口径（同一轮次只响应一次，不抢占当前前台标签，仅补开画布+文件树）。
  const knownChangeTurns = useRef<Set<string>>(new Set());
  useEffect(() => {
    const ready = Object.keys(changesByTurn).filter((turnId) => !knownChangeTurns.current.has(turnId));
    if (ready.length === 0) return;
    knownChangeTurns.current = new Set(Object.keys(changesByTurn));
    useCanvasStore.getState().revealWorkspaceFiles();
  }, [changesByTurn]);
  // 「模型未配置」全局引导条（评审 P1-1）：旅程的隐形闸门在设置页深处，
  // 主界面无任何提示。这里复用模型目录 store（与 WelcomeMessage 同一数据源），
  // 目录就绪后若默认模型不存在于可用对话模型集合，则在输入区上方常驻引导条。
  const catalogStatus = useModelCatalogStore((s) => s.status);
  const catalogModels = useModelCatalogStore((s) => s.models);
  const catalogDefault = useModelCatalogStore((s) => s.defaultModel);
  useEffect(() => {
    void useModelCatalogStore.getState().ensured();
  }, []);
  const needsModelConfig =
    catalogStatus === "ready" &&
    !catalogModels.some((m) => m.kind === "chat" && m.enabled && m.id === catalogDefault);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  // 首屏内联配置展开态（模型未配置时默认展开，配置完成即收起）。
  const [connectOpen, setConnectOpen] = useState(true);
  // 缺模型状态再次出现（如删除了唯一对话模型）时重新展开表单；用户手动收起
  // 不触发该 effect（依赖不变），不会被强行弹开。
  useEffect(() => {
    if (needsModelConfig) setConnectOpen(true);
  }, [needsModelConfig]);
  // 输入草稿按会话持久化（对齐 dsh）：切会话读回 / 实时写回 / 刷新不丢。
  useDraftPersistence(currentSessionId, input, setInput);

  // 发送失败草稿回填（B-2 发送错误可见性）：网络失败时 sendMessage 暂存原文与
  // 附件到 failedSend，这里回填输入框（用户已重新输入时不覆盖）后清除暂存；
  // 回填会经草稿持久化写回会话草稿，切走/切回仍不丢。
  useEffect(() => {
    if (!failedSend) return;
    if (failedSend.sessionId === currentSessionId) {
      setInput((prev) => (prev ? prev : failedSend.text));
      setAttachments((prev) => (prev.length > 0 ? prev : (failedSend.attachments ?? [])));
    }
    clearFailedSend();
  }, [failedSend, currentSessionId, clearFailedSend, setInput, setAttachments]);

  /** 内联配置完成：收起表单 → 如尚无会话则建首个 → 聚焦输入框（UX 报告 P0-4）。 */
  const handleModelConnected = useCallback(() => {
    setConnectOpen(false);
    void startFirstChat();
  }, []);

  // 待处理消息（steerState === "queued"）：输入区上方 QueueDock 的数据源。
  const pendingSteers = messages.filter((m) => m.steerState === "queued");
  // 运行中提交模式（D1）：steer 插话（缺省）/ queue 排队（全局 UI 偏好）。
  const handleSend = (mentions?: MentionData[]) => {
    const text = input.trim();
    // 拾取的浏览器元素已以 `#BrowserElement:{JSON}` token 内联在 input 中，随消息直接发送。
    // busy 时提交 = 排队（sendMessage 缺省 mode=queue，等待会话结束后自动发送）；
    // 插话（中断当前会话并立即发送）仅经 QueueDock 推送按钮（steerNow）触发。
    if (!text && attachments.length === 0) return;
    sendMessage(text, attachments.length > 0 ? attachments : undefined, {
      model: selectedModel || undefined,
      mentions,
    });
    setInput("");
    setAttachments([]);
  };

  /** 运行中「立即插话」（走查 C-4）：中断当前任务并立即发送输入框内容。
   *  与 QueueDock steerNow 同一 force 通道（后端忙碌裁决走强推分支）；
   *  附件随消息发送（force 分支允许完整消息本体）。 */
  const handleSteerNow = useCallback(() => {
    const text = input.trim();
    if (!text) return;
    sendMessage(text, attachments.length > 0 ? attachments : undefined, { force: true });
    setInput("");
    setAttachments([]);
  }, [input, attachments, sendMessage]);

  const handleEditMessage = useCallback((content: string) => {
    // 编辑历史用户消息：回填到输入框供修改后重新发送。
    setInput(content);
  }, []);

  /** 空态 GoalBar 入口（走查 C-1）：预填 `/goal ` 并把光标落到命令之后，
   *  用户直接续写目标描述即可，无需自己拼斜杠命令。 */
  const handleRequestGoal = useCallback(() => {
    setInput("/goal ");
    focusComposerAtEnd();
  }, []);

  // 传给 MessageList 的回调一律 useCallback 稳定引用：否则 MessageList 的 memo 会被
  // 每次 ChatView 渲染产生的新函数击穿，整棵消息子树仍然全量重渲染。
  const handleSuggestionClick = useCallback(
    (text: string, workspacePath?: string | null) => {
      if (workspacePath) void sendInWorkspace(text, workspacePath);
      else sendMessage(text);
    },
    [sendInWorkspace, sendMessage],
  );

  const handleForkMessage = useCallback(
    (m: Message) => {
      if (currentSessionId) forkSession(currentSessionId, m.id);
    },
    [currentSessionId, forkSession],
  );

  const handleRetry = useCallback(() => {
    if (currentSessionId) void retrySession(currentSessionId, selectedModel || undefined);
  }, [currentSessionId, retrySession, selectedModel]);

  // 「继续」恢复：上下文超限错误回合操作行按钮，等价于用户手动发送"继续"文本——
  // 引擎收到后自愈压缩历史并接续本轮任务，免去手动输入（对齐 dsh 手动续跑）。
  const handleContinue = useCallback(() => {
    if (currentSessionId) void sendMessage("继续");
  }, [currentSessionId, sendMessage]);

  const handleWorkspaceChange = (ws: Workspace | null) => {
    setCurrentWorkspace(ws?.id ?? null);
    // 切换工作空间优先复用该工作空间最近的会话（sessions 列表按最近更新排序），
    // 该工作空间尚无会话时才自动新建——避免反复切换堆积同名占位会话（UX 缺陷 N10）。
    if (ws) {
      const latest = useChatStore.getState().sessions.find((s) => s.workspace_id === ws.id);
      if (latest) void switchSession(latest.id);
      else void createNewSession();
    }
  };

  const selectedWorkspace = workspaces.find((w) => w.id === currentWorkspaceId) ?? null;

  // 主对话区最小宽度保护：画布可占的最大宽度 = 视图容器宽 - 对话区下限。
  // 容器宽取实际 DOM 测量（扣除侧边栏等），渲染宽度与画布拖拽上限都用该值收敛，
  // 避免画布把对话区挤压到下限以下；窗口尺寸变化时重算。
  const chatViewRef = useRef<HTMLDivElement | null>(null);
  const [, setResizeTick] = useState(0);
  useEffect(() => {
    const onResize = () => setResizeTick((t) => t + 1);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  const containerWidth = chatViewRef.current?.clientWidth ?? window.innerWidth;
  const canvasMaxWidth = Math.max(0, containerWidth - CHAT_AREA_MIN_WIDTH);
  const canvasEffectiveWidth = Math.min(canvasWidth, canvasMaxWidth);

  return (
    <div
      ref={chatViewRef}
      /* 视图进场统一由 app/routes.tsx 的路由层包裹（VIEW_MOTION），此处只管布局。 */
      className="flex flex-1 h-full overflow-hidden bg-[var(--color-bg-app)] relative min-h-0 theme-transition"
    >
      <div
        className="flex flex-col flex-1 h-full relative z-10"
        style={{ minWidth: CHAT_AREA_MIN_WIDTH }}
      >
        <ChatHeader
          isCanvasOpen={isOpen}
          onCanvasClick={toggleCanvas}
        />
        {/* 首屏初始化失败横幅（缺陷 2）：initChat 列表拉取在边车就绪竞态重试
            耗尽后仍失败时，常驻展示原因并提供手动重试——此前仅 console.error，
            用户面对空侧边栏无从理解。 */}
        {initError && (
          <div
            className="shrink-0 mx-4 mb-2 rounded-lg px-3 py-2 text-13"
            style={{
              background: "var(--color-error-subtle)",
              color: "var(--color-text-secondary)",
              border: "1px solid var(--color-border-default)",
            }}
          >
            <div className="flex items-center gap-2">
              <AlertCircle size={15} style={{ color: "var(--color-error)" }} className="shrink-0" />
              <span className="flex-1 min-w-0">会话数据加载失败：{initError}</span>
              <button
                type="button"
                onClick={() => void initChat()}
                className="shrink-0 rounded-md px-2.5 py-1 font-medium transition-colors"
                style={{ color: "var(--color-accent)", background: "var(--color-accent-subtle)" }}
              >
                重试
              </button>
            </div>
          </div>
        )}
        <MessageList messages={messages} isLoading={isLoading} onSuggestionClick={handleSuggestionClick} onEditMessage={handleEditMessage} onForkMessage={handleForkMessage} onCancelSteering={cancelSteering} onEditSteering={editSteering} onRetry={handleRetry} onContinue={handleContinue} />
        {activeQuestion && (
          <div className="shrink-0">
            <QuestionPopover message={activeQuestion.message} schema={activeQuestion.schema} />
          </div>
        )}
        {/* 待处理消息坞（QueueDock）：输入区上方集中管理排队消息（插话/排队双通道），
            支持编辑 / 删除 / 排队提升为插话。压缩中无操作意义，隐藏。 */}
        {!compacting && (
          <QueueDock
            items={pendingSteers}
            running={isLoading}
            onEdit={(msgId, itemId, text) => editSteering(currentSessionId ?? "", msgId, itemId, text)}
            onDelete={(msgId, itemId) => cancelSteering(currentSessionId ?? "", msgId, itemId)}
            onPromote={(msgId, itemId) => steerNow(currentSessionId ?? "", msgId, itemId)}
          />
        )}
        {/* GoalBar 固定紧贴输入框上方，gen-ui 提问卡片在其上方展开，避免被顶起 */}
        <GoalBar onRequestGoal={handleRequestGoal} />
        {/* 模型未配置引导条（UX 报告 P0-4）：不跳设置页，就地展开供应商 + 模型表单，
            配置完成即在首屏内可发送第一条消息。 */}
        {needsModelConfig && (
          <div
            className="shrink-0 mx-4 mb-2 rounded-lg px-3 py-2 text-13"
            style={{
              background: "var(--color-warning-subtle)",
              color: "var(--color-text-secondary)",
              border: "1px solid var(--color-border-default)",
            }}
          >
            <div className="flex items-center gap-2">
              <AlertCircle size={15} style={{ color: "var(--color-warning)" }} className="shrink-0" />
              <span className="flex-1 min-w-0">
                尚未配置可用的对话模型，发送前需先完成配置。
              </span>
              <button
                type="button"
                onClick={() => setConnectOpen((v) => !v)}
                className="shrink-0 rounded-md px-2.5 py-1 font-medium transition-colors"
                style={{ color: "var(--color-accent)", background: "var(--color-accent-subtle)" }}
              >
                {connectOpen ? "收起" : "立即配置"}
              </button>
            </div>
            {connectOpen && (
              <div className="mt-3 rounded-lg p-3" style={{ background: "var(--color-bg-app)" }}>
                <ConnectModelStep onDone={handleModelConnected} />
              </div>
            )}
          </div>
        )}
        <MessageInput
          input={input}
          setInput={setInput}
          onSend={handleSend}
          onStop={stopTask}
          isLoading={isLoading}
          selectedModel={selectedModel}
          onModelChange={setSelectedModel}
          selectedWorkspace={selectedWorkspace}
          onWorkspaceChange={handleWorkspaceChange}
          attachments={attachments}
          onAttachmentsChange={setAttachments}
          onSteerNow={handleSteerNow}
        />
      </div>

      {/* AnimatePresence 必须包住 Canvas：否则 isOpen 置 false 时组件立即卸载，
          CanvasView 上声明的 exit 永不执行，关闭面板会「啪」地瞬间消失（ADR-015 D4）。 */}
      <AnimatePresence>
        {isOpen && (
          <CanvasView
            width={canvasEffectiveWidth}
            setWidth={setCanvasWidth}
            maxWidth={canvasMaxWidth}
          />
        )}
      </AnimatePresence>
    </div>
  );
}
