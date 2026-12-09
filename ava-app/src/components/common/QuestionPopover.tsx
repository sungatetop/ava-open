import { useMemo } from "react";
import { motion } from "framer-motion";
import { HelpCircle } from "lucide-react";
import { GenUI } from "./GenUI";
import { useChatStore } from "../../store/chatStore";

interface QuestionPopoverProps {
  message: string;
  schema: Record<string, unknown>;
  /** 提交回答回调（默认走全局 chatStore；画布内嵌聊天按会话传入） */
  onSubmit?: (data: Record<string, unknown>) => Promise<void>;
  /** 取消回调（默认走全局 chatStore） */
  onCancel?: () => Promise<void>;
}

/**
 * 智能体提问表单的内联弹出卡片：贴在对话输入区正上方、向上弹出，
 * 不使用全局 Modal（避免全屏遮罩触发原生 webview 隐藏，也保留会话上下文可见）。
 */
export function QuestionPopover({ message, schema, onSubmit, onCancel }: QuestionPopoverProps) {
  const { submitQuestionAnswer, workspaces, sessions, currentSessionId, currentWorkspaceId } =
    useChatStore();

  // 当前工作区绝对路径（供 GenUI 文件上传使用）。
  const workspacePath = useMemo(
    () =>
      workspaces.find((w) => w.id === currentWorkspaceId)?.path ??
      sessions.find((s) => s.id === currentSessionId)?.workspace_path ??
      sessions[0]?.workspace_path ??
      workspaces[0]?.path,
    [workspaces, sessions, currentSessionId, currentWorkspaceId],
  );

  const handleSubmit = async (data: Record<string, unknown>) => {
    if (onSubmit) {
      await onSubmit(data);
    } else {
      await submitQuestionAnswer(JSON.stringify(data));
    }
  };

  const handleCancel = async () => {
    if (onCancel) {
      await onCancel();
    } else {
      await submitQuestionAnswer(JSON.stringify({ cancelled: true }));
    }
  };

  const title = (schema as { title?: string })?.title || "提问";

  return (
    <motion.div
      initial={{ opacity: 0, y: 10 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.18, ease: "easeOut" }}
      className="px-5 lg:px-8"
    >
      <div className="mx-auto w-full max-w-[800px]">
        <div className="mb-2 overflow-hidden rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] shadow-[var(--shadow-lg)] theme-transition">
          <div className="flex items-center gap-2 border-b border-[var(--color-border-subtle)] px-4 py-2.5">
            <HelpCircle size={14} className="shrink-0 text-[var(--color-accent)]" />
            <span className="min-w-0 truncate text-12 font-semibold text-[var(--color-text-primary)]">
              {title}
            </span>
            <span className="ml-auto shrink-0 text-11 text-[var(--color-text-tertiary)]">
              等待用户回复
            </span>
          </div>
          <div className="max-h-[40vh] overflow-y-auto custom-scrollbar px-4 py-3">
            {message && (
              <p className="mb-3 text-13 leading-relaxed text-[var(--color-text-secondary)]">
                {message}
              </p>
            )}
            <GenUI
              key={JSON.stringify(schema)}
              schema={schema as never}
              onSubmit={handleSubmit}
              onCancel={handleCancel}
              workspacePath={workspacePath}
            />
          </div>
        </div>
      </div>
    </motion.div>
  );
}
