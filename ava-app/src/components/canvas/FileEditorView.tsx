// 文件工作台首页：canvas 无活动 tab 时的功能入口（工具卡片 + 空状态）。
// 文件树已上提为 CanvasView 级常驻侧板（WorkspaceTreePanel），本组件不再承载。
import { FolderOpen } from "lucide-react";
import { CanvasHomeView, HomeToolType } from "./CanvasHomeView";

interface FileEditorViewProps {
  /** 欢迎页「功能」卡片点击回调 */
  onOpenTool?: (type: HomeToolType) => void;
  /** 是否显示欢迎页「功能」工具卡片区（群资源等文件专用工作区隐藏，默认显示）。 */
  showTools?: boolean;
}

export function FileEditorView({ onOpenTool, showTools = true }: FileEditorViewProps) {
  return (
    <div className="h-full flex flex-col bg-[var(--color-bg-app)]">
      <div className="flex-1 min-w-0 overflow-auto bg-[var(--color-bg-app)]">
        {onOpenTool ? (
          <CanvasHomeView onOpenTool={onOpenTool} showTools={showTools} />
        ) : (
          <div className="h-full flex flex-col items-center justify-center gap-2 text-center">
            <FolderOpen size={40} className="text-[var(--color-text-quaternary)]" />
            <p className="text-sm text-[var(--color-text-secondary)]">从右侧文件树打开文件</p>
            <p className="text-12 text-[var(--color-text-tertiary)]">
              支持文本/代码/Markdown 编辑，以及 HTML/图片/音视频预览
            </p>
          </div>
        )}
      </div>
    </div>
  );
}
