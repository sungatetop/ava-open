import { useState } from "react";
import { Files, FileText, Eye, Edit2, Save } from "lucide-react";
import { Artifact } from "../../types/canvas";
import { Tooltip } from "../common/Tooltip";
import { filesApi } from "../../api/files";
import { fileTypeTone, toneClass } from "../../constants/iconTones";
import { OpenWithButton } from "./OpenWithMenu";
import { MonacoCanvasEditor } from "./MonacoCanvasEditor";
import { FileEditorView } from "./FileEditorView";
import { TerminalPanel } from "./TerminalPanel";
import { GitView } from "./GitView";
import { CanvasChatView } from "./CanvasChatView";
import { CreativeCanvasView } from "../creative/CreativeCanvasView";
import { ButlerWorkbench } from "../butler/ButlerWorkbench";
import { AgentTeamPanelArtifact } from "../agent-team/AgentTeamPanelArtifact";
import { GroupPanelArtifact } from "../group/GroupPanelArtifact";
import { WorkPanelArtifact } from "../chat/workpanel/WorkPanelArtifact";
import { BrowserView } from "../browser/BrowserView";
import { CodeContent, CodeEditor, HtmlContent, MarkdownContent, TextContent } from "./artifactDocContent";
import { ImageContent, VideoContent, AudioContent } from "./artifactMediaContent";
import { PdfContent, SpreadsheetContent, SlidesContent, WordContent } from "./artifactOfficeContent";
import { LoadFallback } from "./artifactLoaders";

interface ArtifactContentProps {
  artifact: Artifact | null;
  /** 工作区根路径（透传给 FileContent 的读写与外部打开） */
  workspacePath?: string;
  /** 上层有遮罩（如新增标签下拉菜单）时为 true，BrowserView 会隐藏原生 webview 避免遮挡菜单。 */
  isOverlayBlocked?: boolean;
}

/**
 * 从文件系统打开的文件（含 filePath 的文本类 artifact）：
 * 顶部工具栏（预览/编辑切换、外部打开、保存）+ 内容区。
 * 二进制文件（图片等）传 `binary`：隐藏编辑/保存，恒为预览模式。
 */
function FileContent({
  artifact,
  workspacePath,
  binary = false,
  render,
}: {
  artifact: Artifact;
  workspacePath?: string;
  /** 二进制文件：内容不可编辑（content 仅为路径），隐藏预览/编辑切换与保存。 */
  binary?: boolean;
  render: (content: string, mode: "preview" | "edit", onChange: (v: string) => void) => React.ReactNode;
}) {
  const [mode, setMode] = useState<"preview" | "edit">("preview");
  const [content, setContent] = useState(artifact.content);
  const [edited, setEdited] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // artifact 身份/内容变化时在渲染期同步重置本地态。
  // 不能用 effect：effect 在提交后才执行，会先渲染一帧「新工具栏 + 旧内容」，
  // 造成切换文件（tab 切换 / 文件树单击原地替换）时的内容混入；
  // 渲染期 setState 会先完成重置再提交，保证工具栏与内容同帧一致。
  const identity = `${artifact.id}\u0000${artifact.content}`;
  const [prevIdentity, setPrevIdentity] = useState(identity);
  if (prevIdentity !== identity) {
    setPrevIdentity(identity);
    setContent(artifact.content);
    setEdited(false);
    setMode("preview");
    setError(null);
  }

  const saveFile = async () => {
    if (!artifact.filePath) return;
    setSaving(true);
    setError(null);
    try {
      await filesApi.write(artifact.filePath, content, workspacePath);
      setEdited(false);
    } catch (e) {
      setError(`保存失败: ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const onChange = (v: string) => {
    setContent(v);
    setEdited(true);
  };

  return (
    <div className="h-full flex flex-col bg-[var(--color-bg-app)]">
      {/* 工具栏 */}
      <div className="h-10 px-3 flex items-center justify-between gap-3 border-b border-[var(--color-border-default)] shrink-0 theme-transition">
        <div className="flex min-w-0 items-center gap-2">
          <FileText
            size={15}
            className={`shrink-0 ${toneClass(fileTypeTone(artifact.filePath || artifact.title || "")).icon}`}
          />
          <span className="truncate text-13 font-medium text-[var(--color-text-primary)]">
            {artifact.filePath || artifact.title}
          </span>
          {edited && <span className="shrink-0 text-[var(--color-accent)]">●</span>}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!binary && (
            <>
              <Tooltip content="预览" side="bottom">
                <button
                  onClick={() => setMode("preview")}
                  aria-label="预览"
                  aria-pressed={mode === "preview"}
                  className={`grid h-7 w-7 place-items-center rounded-md text-12 transition-colors ${
                    mode === "preview"
                      ? "bg-[var(--color-bg-active)] text-[var(--color-text-primary)] border border-[var(--color-border-default)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  <Eye size={14} />
                </button>
              </Tooltip>
              <Tooltip content="编辑" side="bottom">
                <button
                  onClick={() => setMode("edit")}
                  aria-label="编辑"
                  aria-pressed={mode === "edit"}
                  className={`grid h-7 w-7 place-items-center rounded-md text-12 transition-colors ${
                    mode === "edit"
                      ? "bg-[var(--color-bg-active)] text-[var(--color-text-primary)] border border-[var(--color-border-default)]"
                      : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  <Edit2 size={14} />
                </button>
              </Tooltip>
            </>
          )}
          {artifact.filePath && (
            <OpenWithButton variant="toolbar" filePath={artifact.filePath} workspacePath={workspacePath} />
          )}
          {!binary && (
            <Tooltip content={saving ? "保存中..." : "保存"} side="bottom">
              <button
                onClick={saveFile}
                disabled={saving || !edited}
                aria-label={saving ? "保存中" : "保存"}
                className="grid h-7 w-7 place-items-center rounded-md text-12 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-40"
              >
                <Save size={14} />
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      {error && (
        <div className="px-4 py-2 text-xs text-[var(--color-error)] border-b border-[var(--color-border-default)] bg-[var(--color-error-subtle)]">
          {error}
        </div>
      )}

      {/* 文件树打开时预读失败（超大 / 非 UTF-8 / 不存在）：直接给出失败提示，
          否则会显示一个空编辑器，看起来像"文件打开后没有内容"。 */}
      {artifact.loadFailed && (
        <div className="flex-1 min-h-0">
          <LoadFallback label={`无法打开 ${artifact.title}`} />
        </div>
      )}

      {/* 文件树已上提为 CanvasView 级常驻侧板（WorkspaceTreePanel），此处仅渲染内容。 */}
      {!artifact.loadFailed && (
        <div className="flex-1 min-h-0 overflow-hidden">
          {render(content, mode, onChange)}
        </div>
      )}
    </div>
  );
}

function EmptyState() {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 bg-[var(--color-bg-app)] theme-transition">
      <Files size={32} className="text-[var(--color-text-tertiary)]" />
      <p className="text-sm text-[var(--color-text-secondary)]">工作台</p>
      <p className="text-12 text-[var(--color-text-tertiary)]">
        内容面板由 ava-server 边车提供（薄壳架构）
      </p>
    </div>
  );
}

/**
 * 渲染 artifact 的真实内容（按类型分派）。
 * 内容由 ava-server 提供并写入 artifact.content。
 */
export function ArtifactContent({ artifact, workspacePath, isOverlayBlocked = false }: ArtifactContentProps) {
  if (!artifact) return <EmptyState />;

  switch (artifact.type) {
    case "html":
      // 从文件系统打开的文件：带工具栏（预览/编辑/保存/打开所在文件夹）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? <HtmlContent artifact={{ ...artifact, content }} workspacePath={workspacePath} /> : <CodeEditor content={content} language={artifact.language} onChange={onChange} />
            }
          />
        );
      }
      return <HtmlContent artifact={artifact} workspacePath={workspacePath} />;
    case "markdown":
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? <MarkdownContent artifact={{ ...artifact, content }} /> : <CodeEditor content={content} language={artifact.language} onChange={onChange} />
            }
          />
        );
      }
      return <MarkdownContent artifact={artifact} />;
    case "diff":
      // 重型差异编辑器：对比 original 与 modified
      return (
        <MonacoCanvasEditor
          isDiff
          original={artifact.originalContent ?? ""}
          modified={artifact.modifiedContent ?? artifact.content}
          language={artifact.language}
        />
      );
    case "code":
    case "react":
      // 重型只读代码编辑器
      if (artifact.type === "code" && artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, _mode, onChange) => <CodeEditor content={content} language={artifact.language} onChange={onChange} />}
          />
        );
      }
      return (
        <MonacoCanvasEditor
          value={artifact.content}
          language={artifact.language}
          readOnly
        />
      );
    case "text":
    case "file":
      // 未识别扩展名的真实文件（带 filePath）：按纯文本打开。
      // 只有「没有 filePath 的占位 artifact」（工具栏新建的「文件」标签）才渲染工作台首页，
      // 否则任何未知扩展名都会静默退化成首页，看起来像"文件打不开"。
      if (artifact.type === "file" && artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content, _mode, onChange) => <CodeEditor content={content} language={artifact.language} onChange={onChange} />}
          />
        );
      }
      if (artifact.type === "file") {
        // 无具体文件的占位 artifact：渲染工作台首页（文件树见 CanvasView 常驻侧板）。
        return <FileEditorView />;
      }
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath}
            render={(content) => <TextContent artifact={{ ...artifact, content }} />}
          />
        );
      }
      return <CodeContent artifact={artifact} />;
    case "terminal":
      return <TerminalPanel workspacePath={workspacePath} />;
    case "review":
      return <GitView workspacePath={workspacePath} />;
    case "chat":
      return <CanvasChatView workspacePath={workspacePath} />;
    case "butler_workbench":
      // 管家工作台：作为 Canvas 的常驻标签页，内容为「最近会话 + 产物」两个列表。
      return <ButlerWorkbench />;
    case "agent_team_panel":
      // 智能体团队面板：由团队详情页打开，内容为运行上下文 / 成员 / 任务板 / 共识 + 系统运行状态。
      return <AgentTeamPanelArtifact />;
    case "group_panel":
      // 群面板：由群聊视图打开，内容为群成员 / 群文件（原右侧折叠面板纳入 Canvas）。
      return <GroupPanelArtifact />;
    case "work_panel":
      // 会话工作面板：todo 清单 + 链接/生成文件两个列表（有 todo 时自动打开）。
      return <WorkPanelArtifact />;
    case "browser":
      return <BrowserView layoutKey={artifact.id} isOverlayBlocked={isOverlayBlocked} leftInteractiveInset={8} />;
    case "image":
      // 从文件系统打开的图片：保留文件工作区工具栏（可打开文件树），预览模式展示图片。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <ImageContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <ImageContent artifact={artifact} workspacePath={workspacePath} />;
    case "video":
      // 从文件系统打开的视频：与图片一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <VideoContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <VideoContent artifact={artifact} workspacePath={workspacePath} />;
    case "audio":
      // 从文件系统打开的音频：与图片/视频一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <AudioContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <AudioContent artifact={artifact} workspacePath={workspacePath} />;
    case "pdf":
      // 从文件系统打开的 PDF：与图片/视频一致挂文件工作区工具栏（binary 仅预览）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <PdfContent artifact={{ ...artifact, content }} workspacePath={workspacePath} />
            )}
          />
        );
      }
      return <PdfContent artifact={artifact} workspacePath={workspacePath} />;
    case "word":
      // 从文件系统打开的 Word 文档：挂文件工作区工具栏，隐藏 viewer 自带工具栏避免双栏。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <WordContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
            )}
          />
        );
      }
      return <WordContent artifact={artifact} workspacePath={workspacePath} />;
    case "spreadsheet":
      if (artifact.type === "spreadsheet" && artifact.filePath) {
        return (
          <FileContent
            artifact={artifact}
            workspacePath={workspacePath}
            render={(content, mode, onChange) =>
              mode === "preview" ? (
                <SpreadsheetContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
              ) : (
                <CodeEditor content={content} language={artifact.language} onChange={onChange} />
              )
            }
          />
        );
      }
      return <SpreadsheetContent artifact={artifact} workspacePath={workspacePath} />;
    case "slides":
      // 从文件系统打开的演示文稿：挂文件工作区工具栏，隐藏 viewer 自带工具栏避免双栏（底部翻页栏保留）。
      if (artifact.filePath) {
        return (
          <FileContent artifact={artifact} workspacePath={workspacePath} binary
            render={(content) => (
              <SlidesContent artifact={{ ...artifact, content }} workspacePath={workspacePath} showToolbar={false} />
            )}
          />
        );
      }
      return <SlidesContent artifact={artifact} workspacePath={workspacePath} />;
    case "creative_canvas":
      return <CreativeCanvasView />;
    default:
      return <TextContent artifact={artifact} />;
  }
}
