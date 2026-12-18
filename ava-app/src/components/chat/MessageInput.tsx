import { useEffect, useRef } from "react";
import { AudioLines, ListEnd, Plus, Zap } from "lucide-react";
import type { Workspace } from "../../api/workspaces";
import { useChatStore } from "../../store/chatStore";
import { useBrowserElementStore } from "../../store/browserElementStore";
import type { Attachment } from "../../types/chat";
import type { ContextUsage, TokenUsage } from "../../types/engine";
import type { MentionData } from "../../utils/mentionConstants";
import { extractMentions } from "../../utils/mentionConstants";
import { FileChip } from "../common/FileChip";
import { Tooltip } from "../common/Tooltip";
import { AgentSwitcher } from "./AgentSwitcher";
import { ContentEditableMentionInput, type MentionNode } from "./input/ContentEditableMentionInput";
import { MentionOverlay } from "./input/MentionOverlay";
import { PermissionModeMenu } from "./input/PermissionModeMenu";
import { PlanChip } from "./input/PlanChip";
import { ContextUsageButton } from "./input/ContextUsageButton";
import { CacheHitChip } from "./input/CacheHitChip";
import { ModelSelector } from "./input/ModelSelector";
import { SendButton } from "./input/SendButton";
import { VoiceButton } from "./input/VoiceButton";
import { WorkspaceSwitcher } from "./input/WorkspaceSwitcher";
import { useCompactMode } from "./input/useCompactMode";
import { useMentionCandidates } from "./input/useMentionCandidates";
import { useMessageAttachments } from "./input/useMessageAttachments";
import { useMessageVoice } from "./input/useMessageVoice";

interface MessageInputProps {
  input: string;
  setInput: (value: string) => void;
  onSend: (mentions?: MentionData[]) => void;
  onStop: () => void;
  isLoading: boolean;
  selectedModel: string;
  onModelChange: (model: string) => void;
  selectedWorkspace?: Workspace | null;
  onWorkspaceChange?: (ws: Workspace | null) => void;
  /** 已选附件（用于预览与随消息发送） */
  attachments?: Attachment[];
  onAttachmentsChange?: (attachments: Attachment[]) => void;
  /** 上下文占用快照覆盖（Canvas 内嵌聊天等本地 runtime 场景传入；缺省读全局 chatStore）。 */
  contextUsage?: ContextUsage | null;
  /** 本会话累计用量覆盖（Canvas 内嵌聊天等本地 runtime 场景传入；缺省读全局 chatStore）。 */
  sessionUsage?: TokenUsage | null;
  /** 压缩进行中覆盖（缺省读全局 chatStore）。 */
  compacting?: boolean;
  /** 手动压缩回调覆盖（缺省用全局 chatStore.compactSession）。 */
  onCompact?: () => void;
  /** 运行中「立即插话」回调（走查 C-4）：中断当前任务并立即发送输入框内容。
   *  缺省不渲染插话按钮（Canvas 内嵌聊天等本地 runtime 场景无 force 通道）。 */
  onSteerNow?: () => void;
}

export function MessageInput({
  input,
  setInput,
  onSend,
  onStop,
  isLoading,
  selectedModel,
  onModelChange,
  selectedWorkspace,
  onWorkspaceChange,
  attachments,
  onAttachmentsChange,
  contextUsage: contextUsageProp,
  sessionUsage: sessionUsageProp,
  compacting: compactingProp,
  onCompact,
  onSteerNow,
}: MessageInputProps) {
  // 窄容器适配：按 omnibox 实际宽度逐级隐藏工具栏文字标签（useCompactMode）。
  const { omniboxRef, compact } = useCompactMode();
  const {
    handlePickAttachments,
    handlePasteFiles,
    dragOver,
    handleDragOver,
    handleDragLeave,
    handleDrop,
    removeAttachment,
  } = useMessageAttachments({ attachments, onAttachmentsChange });

  const insertMentionRef = useRef<((node: MentionNode, range?: { start: number; end: number }) => void) | null>(null);
  const { sttEnabled, realtimeActive, voiceStatus, voiceElapsedSec, rtStatus, rtPartial, handleVoiceClick } =
    useMessageVoice(insertMentionRef);

  // 内置浏览器拾取元素：事件中枢暂存到 store，这里逐个以 `#BrowserElement:{JSON}` token
  // 插入输入区渲染为 pill block（对齐 Qbot），插入完成后清空暂存。
  const pendingElements = useBrowserElementStore((s) => s.pendingElements);
  const clearPendingElements = useBrowserElementStore((s) => s.clearAll);
  useEffect(() => {
    if (pendingElements.length === 0) return;
    for (const el of pendingElements) {
      insertMentionRef.current?.({
        type: "browser_element",
        id: el.id,
        name: el.tagName || "el",
        tagName: el.tagName,
        selector: el.selector,
        url: el.url,
        text: el.text,
        xpath: el.xpath,
        outerHTML: el.outerHTML,
        innerText: el.innerText,
      });
    }
    clearPendingElements();
  }, [pendingElements, clearPendingElements]);

  // 工作空间列表统一从 store 读取，保证与侧边栏数据源一致。

  const workspaces = useChatStore((s) => s.workspaces);
  // 上下文占用快照（turn_end 下发）与手动压缩态（对齐 claude-code ctx 状态栏 / /compact）。
  // prop 覆盖优先（Canvas 内嵌聊天用本地 runtime），未传时回退全局 chatStore。
  const storeContextUsage = useChatStore((s) => s.contextUsage);
  const storeCompacting = useChatStore((s) => s.compacting);
  const storeCompactSession = useChatStore((s) => s.compactSession);
  const contextUsage = contextUsageProp !== undefined ? contextUsageProp : storeContextUsage;
  const storeSessionUsage = useChatStore((s) => s.sessionUsage);
  const sessionUsage = sessionUsageProp !== undefined ? sessionUsageProp : storeSessionUsage;
  const compacting = compactingProp !== undefined ? compactingProp : storeCompacting;
  const handleCompact = onCompact ?? storeCompactSession;

  // 当前工作区（文件候选搜索的工作区根，与文件树数据源一致）。
  const currentWorkspace = workspaces.find((w) => w.id === selectedWorkspace?.id) ?? selectedWorkspace ?? null;

  const { mention, pluginNameResolver } = useMentionCandidates({ insertMentionRef, currentWorkspace });

  // 加载工作空间列表（列表由 store 提供，此处无需本地加载）

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // 先处理 mention 菜单键盘交互（↑↓/Enter/Tab/Esc）。
    if (mention.handleKeyDown(e)) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      // 回合进行中允许 Enter 插话（steer，chatStore 按纯文本入队）；压缩中禁止。
      if (input.trim() && !compacting) {
        onSend(extractMentions(input));
      }
    }
  };

  return (
    <div className="px-5 lg:px-8 pb-4 pt-2">
      <div className="max-w-[800px] mx-auto">
        {/* 运行中通道提示（走查 C-4）：回车发送默认走「排队」通道——本轮不注入，
            本轮完成后才作为新用户轮次发出；此前无任何提示，用户以为立即送达。
            有输入时显示通道语义 + 「立即插话」（force 中断当前任务并立即发送）。 */}
        {isLoading && !compacting && input.trim().length > 0 && (
          <div className="mb-1.5 flex flex-wrap items-center gap-1.5 px-1 text-11 text-[var(--color-text-tertiary)]">
            <ListEnd size={12} className="shrink-0" aria-hidden />
            <span>任务运行中：发送后将排队，本轮结束才发出</span>
            {onSteerNow && (
              <Tooltip content="中断当前任务并立即发送" side="top">
                <button
                  type="button"
                  onClick={onSteerNow}
                  className="flex items-center gap-0.5 text-[var(--color-accent)] transition-colors hover:text-[var(--color-accent-hover)]"
                >
                  <Zap size={12} aria-hidden />
                  立即插话
                </button>
              </Tooltip>
            )}
          </div>
        )}
        <div
          ref={omniboxRef}
          onDragOver={handleDragOver}
          onDragLeave={handleDragLeave}
          onDrop={handleDrop}
          className={`omnibox${compact ? ` omnibox-compact-${compact}` : ""}${dragOver ? " omnibox-drag" : ""}`}
        >
          {/* 待发送附件行（对齐参考稿）：胶囊 chip 置于 omnibox 内部顶部，正文在其下输入。 */}
          {attachments && attachments.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 px-3 pt-2.5">
              {attachments.map((a) => (
                <FileChip key={a.id} attachment={a} onRemove={() => removeAttachment(a.id)} />
              ))}
            </div>
          )}
          <div className="input-main-row">
            <div className="relative flex-1">
              <ContentEditableMentionInput
                value={input}
                onChange={setInput}
                onQuery={mention.handleQueryChange}
                onKeyDown={handleKeyDown}
                insertMentionRef={insertMentionRef}
                pluginNameResolver={pluginNameResolver}
                onPasteFiles={handlePasteFiles}
                placeholder="输入消息 @ 提及智能体 / # 提及技能或插件，Enter 发送，Shift+Enter 换行"
              />
            </div>
          </div>

          {/* mention 候选浮层锚定 .omnibox（position: relative）本身：
              bottom-full 对齐输入框外沿，避免锚到内层文本区而被 padding 顶入框内；
              mb-3(12px) 恰好越过 pt-2 + GoalBar mb-1 的间隙，不遮挡上方 GoalBar。 */}
          {mention.query && (
            <MentionOverlay
              trigger={mention.query.trigger}
              items={mention.items}
              selectedIndex={mention.selectedIndex}
              onSelect={mention.select}
              onHover={mention.setSelectedIndex}
            />
          )}

          {/* 实时识别草稿气泡：partial 增量实时预览（不污染输入框），句终稿经回调插入光标处。
              pointer-events-none 保证不挡输入区点击；锚定 omnibox 上沿，与 mention 浮层同层。 */}
          {realtimeActive && rtStatus === "live" && rtPartial && (
            <div className="pointer-events-none absolute bottom-[calc(100%+8px)] left-0 right-0 z-[var(--z-dropdown)] rounded-md bg-[var(--color-bg-panel)] px-3.5 py-2.5 shadow-[var(--shadow-xl)] theme-transition">
              <div className="flex items-start gap-2">
                <AudioLines size={13} className="mt-0.5 shrink-0 animate-pulse text-[var(--color-error)]" />
                <span className="line-clamp-3 text-xs leading-relaxed text-[var(--color-text-secondary)]">{rtPartial}</span>
              </div>
            </div>
          )}

          <div className="input-bottom-toolbar">
            <div className="input-toolbar">
              {/* 附件上传入口（对齐参考稿的 + 按钮）：选择 / 粘贴 / 拖入统一经 /v1/uploads 落盘为附件。 */}
              <Tooltip content="添加附件" side="top">
                <button className="input-tool-btn" aria-label="添加附件" onClick={() => void handlePickAttachments()}>
                  <Plus size={16} />
                </button>
              </Tooltip>

              {/* 计划模式激活态 chip（plan 时出现，点击退出） */}
              <PlanChip />

              {/* 审批权限模式切换器 */}
              <PermissionModeMenu />

              {/* Agent 切换器（会话主线程身份绑定） */}
              <AgentSwitcher />

              {/* 模型选择器 */}
              <ModelSelector selectedModel={selectedModel} onModelChange={onModelChange} compact={compact} />

              {/* 工作空间切换器 */}
              {onWorkspaceChange && (
                <WorkspaceSwitcher
                  workspaces={workspaces}
                  currentWorkspace={currentWorkspace}
                  onWorkspaceChange={onWorkspaceChange}
                />
              )}

              {/* 缓存命中率（本会话累计）：无缓存活动时自身隐藏 */}
              <CacheHitChip usage={sessionUsage} />

              <ContextUsageButton
                isLoading={isLoading}
                compacting={compacting}
                contextUsage={contextUsage}
                sessionUsage={sessionUsage}
                onCompact={handleCompact}
              />
            </div>
            {sttEnabled && (
              <VoiceButton
                realtimeActive={realtimeActive}
                voiceStatus={voiceStatus}
                voiceElapsedSec={voiceElapsedSec}
                rtStatus={rtStatus}
                onClick={handleVoiceClick}
              />
            )}
            <SendButton
              isLoading={isLoading}
              compacting={compacting}
              input={input}
              attachments={attachments}
              onSend={onSend}
              onStop={onStop}
            />
          </div>
        </div>
      </div>
    </div>
  );
}
