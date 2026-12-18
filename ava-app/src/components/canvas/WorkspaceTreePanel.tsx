// Canvas 级常驻工作区文件树侧板：唯一实例挂在 CanvasView 内容行右侧，
// 开/关、宽度、展开状态跨 tab 保留（IDE explorer 语义）。
// 文件打开逻辑（单击替换 / 双击新开 tab、文本预读、按路径去重）统一收敛于此。
import { useEffect, useRef, useState } from "react";
import { useChatStore } from "../../store/chatStore";
import { filesApi } from "../../api/files";
import { artifactTypeOf, isTextReadable, langOf } from "../../utils/artifactExtractor";
import { artifactFileId } from "../../utils/artifactKey";
import type { ArtifactType } from "../../types/canvas";
import { useCanvasStore } from "../../store/canvasStore";
import { FileTree } from "./FileTree";
import { Tooltip } from "../common/Tooltip";

/**
 * 允许被文件树「单击原地替换」的标签类型：仅文件内容类。
 * 常驻面板与工具标签（管家工作台 / 团队面板 / 会话 / 浏览器 / 终端 / 审查 / 工作面板 /
 * 创作画布）不属于「正在浏览的文件」，单击文件必须新开标签——否则面板会被文件顶替，
 * 并在视图卸载时按 id 被连带关闭（评审 H1）。
 */
const REPLACEABLE_TYPES: ReadonlySet<ArtifactType> = new Set<ArtifactType>([
  "file",
  "code",
  "markdown",
  "html",
  "text",
  "image",
  "pdf",
  "word",
  "spreadsheet",
  "slides",
  "video",
  "audio",
  "react",
  "diff",
]);

/**
 * 从文件树双击打开：若该文件已在某个 tab 打开则切换过去，否则新开 tab。
 * 文本类文件预读内容；二进制文件保留路径由渲染层经 raw/base64 管线懒加载。
 */
export async function openInNewTab(path: string, name: string, workspacePath?: string) {
  const canvasStore = useCanvasStore.getState();
  const id = artifactFileId(workspacePath, path);
  const existing = canvasStore.artifacts.find((a) => a.id === id);
  if (existing) {
    canvasStore.switchArtifact(existing.id);
    return;
  }
  const type = artifactTypeOf(name);
  const textLike = isTextReadable(type, path);
  let content = path;
  let loadFailed = false;
  if (textLike) {
    try {
      const res = await filesApi.read(path, workspacePath);
      content = res.content;
    } catch {
      content = "";
      loadFailed = true;
    }
  }
  canvasStore.setArtifact({
    id,
    title: name,
    type,
    content,
    language: type === "code" ? langOf(name) : undefined,
    filePath: path,
    loadFailed,
  });
}

/**
 * 从文件树单击打开：原地替换当前活动 tab（无活动 tab 或当前 tab 不是文件时新开）。
 * 若目标文件已在其它 tab 打开：直接切换过去，避免原地替换造成同名重复 tab。
 * 原地替换只作用于文件类标签——常驻面板（管家工作台 / 团队面板等）不被文件顶替。
 */
export async function replaceInPlace(path: string, name: string, workspacePath?: string) {
  const canvasStore = useCanvasStore.getState();
  const id = artifactFileId(workspacePath, path);
  const existing = canvasStore.artifacts.find((a) => a.id === id);
  if (existing && existing.id !== canvasStore.activeArtifactId) {
    canvasStore.switchArtifact(existing.id);
    return;
  }
  const type = artifactTypeOf(name);
  const textLike = isTextReadable(type, path);
  let content = path;
  let loadFailed = false;
  if (textLike) {
    try {
      const res = await filesApi.read(path, workspacePath);
      content = res.content;
    } catch {
      content = "";
      loadFailed = true;
    }
  }
  const active = canvasStore.activeArtifact;
  if (active && REPLACEABLE_TYPES.has(active.type)) {
    canvasStore.setArtifact({ ...active, id, title: name, type, content, language: type === "code" ? langOf(name) : undefined, filePath: path, loadFailed });
  } else {
    canvasStore.setArtifact({
      id,
      title: name,
      type,
      content,
      language: type === "code" ? langOf(name) : undefined,
      filePath: path,
      loadFailed,
    });
  }
}

interface WorkspaceTreePanelProps {
  /** 工作区根路径（files API 相对路径锚点，空串 = 会话工作区根目录） */
  workspacePath?: string;
  /** 是否展开（受控：开关入口在 CanvasView 工具栏） */
  open: boolean;
}

export function WorkspaceTreePanel({ workspacePath, open }: WorkspaceTreePanelProps) {
  const [treeWidth, setTreeWidth] = useState(256);
  const isResizingRef = useRef(false);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [refreshToken, setRefreshToken] = useState(0);

  // 订阅 Agent 文件变更：chatStore.fileRevision 自增时让 FileTree 重新扫描。
  const fileRevision = useChatStore((s) => s.fileRevision);
  useEffect(() => {
    if (fileRevision > 0) setRefreshToken((t) => t + 1);
  }, [fileRevision]);

  // 拖拽调宽（150 ~ 视口宽 60%）
  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    isResizingRef.current = true;
  };

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      if (!isResizingRef.current) return;
      const baseX = panelRef.current?.getBoundingClientRect().left ?? 0;
      const newWidth = e.clientX - baseX;
      const maxW = window.innerWidth * 0.6;
      if (newWidth > 150 && newWidth < maxW) {
        setTreeWidth(newWidth);
      }
    };
    const onUp = () => {
      isResizingRef.current = false;
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, []);

  return (
    // 宽度上限：Canvas 被压缩时（窗口变窄 / 对话区最小宽度挤压），shrink-0 的固定
    // 像素宽度会把文件内容列挤成 0（Monaco 宽度塌陷、内容不可见）。上限取
    // 「容器宽 - 240px」，保证内容列至少留 240px；容器过窄时侧板自动让到 0。
    <div
      ref={panelRef}
      className="relative shrink-0 overflow-hidden border-l border-[var(--color-border-default)] bg-[var(--color-bg-panel)] transition-[width] duration-[var(--duration-slow)] theme-transition"
      style={{ width: open ? `${treeWidth}px` : "0px", maxWidth: open ? "calc(100% - 240px)" : undefined }}
    >
      {/* 常驻挂载（不随开关卸载）：宽度过渡期间保留展开状态，开关零重建成本。 */}
      {open && (
        <>
          {/* wrapper 承载定位与命中区，内层只负责视觉；提示用统一 Tooltip */}
          <Tooltip content="拖拽调整文件树宽度" side="bottom" wrapperClassName="absolute left-0 top-0 z-10 h-full w-1.5">
            <div
              onMouseDown={startResize}
              className="h-full w-full cursor-col-resize transition-colors hover:bg-[var(--color-accent)]/40"
            />
          </Tooltip>
          {/* 包裹层须有高度约束（h-full）：否则 FileTree 根部 h-full 解析失败，
              长列表撑开容器被 overflow-hidden 裁剪，滚动失效。 */}
          <div className="h-full w-full">
            <FileTree
              rootPath={workspacePath || ""}
              onOpenFile={(path, name) => void replaceInPlace(path, name, workspacePath)}
              onOpenFileInNewTab={(path, name) => void openInNewTab(path, name, workspacePath)}
              refreshToken={refreshToken}
            />
          </div>
        </>
      )}
    </div>
  );
}
