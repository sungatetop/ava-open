// 团队成员交付卡片（notice kind=team_deliverables）：成员 Present 成功后经调度器
// 中继进团队共享流（live WS + team_sessions.jsonl 投影双路径），content 为 JSON 载荷
// `{ member_id, name, turn, files: [{path, display, description}] }`。
// 整行点击打开：优先走 Canvas 内嵌预览（传入 workspacePath 时，团队消息流场景）；
// 未传（主聊天）走 openPath 系统默认程序（团队共享工作区无会话产物坐标）；
// 浏览器端（非 Tauri）无法调用 openPath，回退 toast 展示路径。
import { useState } from "react";
import { File, Package } from "lucide-react";
import { openPath } from "@tauri-apps/plugin-opener";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { useToastStore } from "../../store/toastStore";
import { Tooltip } from "../common/Tooltip";

/** 交付文件坐标（对齐后端 PresentedFileRef 事件载荷）。 */
interface TeamDeliverableFile {
  path: string;
  display: string;
  description?: string;
}

export function TeamDeliverablesCard({
  content,
  workspacePath,
}: {
  content: string;
  /** 团队工作空间路径：传入则「打开」在 Canvas 内嵌预览（团队消息流场景） */
  workspacePath?: string;
}) {
  const [opening, setOpening] = useState<string | null>(null);
  const toast = useToastStore.getState();

  let files: TeamDeliverableFile[] = [];
  try {
    const parsed = JSON.parse(content) as { files?: TeamDeliverableFile[] };
    files = Array.isArray(parsed.files) ? parsed.files : [];
  } catch {
    files = [];
  }
  if (files.length === 0) return null;

  const open = async (file: TeamDeliverableFile) => {
    if (opening) return;
    setOpening(file.path);
    try {
      if (workspacePath) {
        // 团队语境：Canvas 内嵌预览（对齐团队产物分区点击行为）。
        useSessionArtifactStore.getState().openFilePath(file.path, workspacePath);
        toast.addToast("success", "已在画布打开交付文件", file.display);
      } else {
        await openPath(file.path);
        toast.addToast("success", "已打开交付文件", file.display);
      }
    } catch {
      toast.addToast("info", "交付文件", file.path);
    } finally {
      setOpening(null);
    }
  };

  return (
    <div className="mx-auto w-full max-w-xl my-1 p-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60 theme-transition">
      {/* 头部：标题 + 数量徽章（样式对齐主会话 DeliverablesCard） */}
      <div className="flex items-center gap-2 px-0.5 pb-2">
        <span className="grid h-6 w-6 place-items-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
          <Package size={14} />
        </span>
        <span className="text-[length:var(--wl-meta-size)] tracking-wide text-[var(--color-text-secondary)]">
          成员交付
        </span>
        <span className="px-1.5 py-0.5 rounded bg-[var(--color-accent-subtle)] text-[var(--color-accent)] text-[length:var(--wl-meta-size)]">
          {files.length}
        </span>
      </div>
      <div className="flex flex-col">
        {files.map((file) => (
          <Tooltip
            key={file.path}
            content={file.path}
            variant="multiline"
            side="top"
            wrapperClassName="flex min-w-0"
          >
            <button
              type="button"
              onClick={() => void open(file)}
              className="flex w-full min-w-0 items-center gap-1.5 px-1 py-1 rounded-md text-left transition-colors hover:bg-[var(--color-bg-hover)]"
            >
              <File size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-secondary)]">
                {file.display}
              </span>
              {file.description && (
                <span className="flex-1 min-w-0 truncate text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
                  {file.description}
                </span>
              )}
            </button>
          </Tooltip>
        ))}
      </div>
    </div>
  );
}
