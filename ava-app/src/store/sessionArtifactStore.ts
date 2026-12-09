// 会话产物打开能力：点击聊天流中的产物卡片/文件路径时，在 Canvas 中打开该文件预览。
import { create } from "zustand";
import { SessionArtifact, sessionArtifactFromPath, isTextReadable, langOf } from "../utils/artifactExtractor";
import { useCanvasStore } from "./canvasStore";
import { useChatStore } from "./chatStore";
import { useAuthStore } from "./authStore";
import { useToastStore } from "./toastStore";
import { Artifact } from "../types/canvas";
import { filesApi } from "../api/files";

interface SessionArtifactState {
  /** 在 Canvas 中打开某个产物 */
  openArtifact: (a: SessionArtifact) => void;
  /** 在 Canvas 中打开文件路径（聊天流内点击文件路径）；同 id 产物自动替换并激活。
   *  `workspacePath` 用于相对路径锚定：非会话场景（如团队共享工作区）显式传入。 */
  openFilePath: (path: string, workspacePath?: string) => void;
}

/** 解析当前工作区绝对路径（产物路径基于工作区根目录）。 */
function resolveWorkspacePath(): string | undefined {
  const chatStore = useChatStore.getState();
  const ws = chatStore.workspaces.find((w) => w.id === chatStore.currentWorkspaceId);
  return ws?.path || undefined;
}

/** 解析相对路径应锚定的工作区：优先当前会话绑定的工作区——工具参数中的相对路径
 *  相对该会话的工作区解析，会话是路径的真实归属（全局选中工作区可能指向别处，
 *  如 web 端 localStorage 持久化了另一个工作区）；无会话绑定时回退选中工作区。
 *  供 openFilePath 与 Markdown 本地图片渲染共用。 */
export function resolveSessionWorkspace(): string | undefined {
  const chatStore = useChatStore.getState();
  const session = chatStore.sessions.find((s) => s.id === chatStore.currentSessionId);
  return session?.workspace_path || resolveWorkspacePath();
}

/** 在 Canvas 中打开产物：文本类预读内容，其余类型由 ArtifactContent 经 base64 加载。
 *  预读失败（文件不存在/读取错误）时置 loadFailed，由渲染层展示失败提示。 */
async function openInCanvas(a: SessionArtifact, workspacePath?: string): Promise<void> {
  if (!isFilePathAllowed(a.path)) {
    toastPathBlocked(a.name);
    return;
  }
  const canvasStore = useCanvasStore.getState();
  let content = a.path;
  let loadFailed = false;
  if (!a.remote && isTextReadable(a.type, a.path)) {
    try {
      const res = await filesApi.read(a.path, workspacePath);
      content = res.content;
    } catch {
      content = "";
      loadFailed = true;
    }
  }
  const artifact: Artifact = {
    id: `artifact-${a.id}`,
    title: a.name,
    type: a.type,
    content,
    filePath: a.path,
    language: langOf(a.name),
    loadFailed,
  };
  canvasStore.setArtifact(artifact);
  canvasStore.setIsOpen(true);
}

/** 绝对路径（盘符 / UNC / 根斜杠）：不经工作区解析，直接交给后端按绝对路径读取。 */
function isAbsoluteFSPath(path: string): boolean {
  return /^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(path);
}

/** 路径前缀包含判定（统一分隔符与大小写，Windows 盘符不区分大小写）。 */
function pathInside(path: string, root?: string | null): boolean {
  if (!root) return false;
  const norm = (p: string) => p.replace(/[\\/]+/g, "/").replace(/\/+$/, "").toLowerCase();
  const p = norm(path);
  const r = norm(root);
  return p === r || p.startsWith(`${r}/`);
}

/** 越界打开拦截（UX 报告缺陷 ①-B）：绝对路径必须落在当前账号数据目录或当前
 *  用户工作空间内；相对路径按工作区锚定，天然受限。拦截跨数据目录/任意绝对
 *  路径的产物打开（localStorage 残留或模型输出伪造路径的隐私/安全风险）。 */
export function isFilePathAllowed(path: string): boolean {
  if (!isAbsoluteFSPath(path)) return true;
  const { dataDir } = useAuthStore.getState();
  if (pathInside(path, dataDir)) return true;
  const chatStore = useChatStore.getState();
  const session = chatStore.sessions.find((s) => s.id === chatStore.currentSessionId);
  return [session?.workspace_path, resolveWorkspacePath()].some((ws) => pathInside(path, ws));
}

/** 越界拒绝的统一提示（打开入口与校验共用，文案与 UX 报告 6.5 建议一致）。 */
export function toastPathBlocked(display?: string): void {
  useToastStore.getState().addToast(
    "error",
    "无法打开文件",
    display ? `${display} 不在当前数据目录或工作空间内，已阻止访问` : "该文件不在当前数据目录或工作空间内，已阻止访问",
  );
}

export const useSessionArtifactStore = create<SessionArtifactState>(() => ({
  openArtifact: (a) => openInCanvas(a, resolveWorkspacePath()),
  openFilePath: (rawPath, workspacePath) => {
    const a = sessionArtifactFromPath(rawPath);
    if (!a) return;
    void openInCanvas(
      a,
      isAbsoluteFSPath(a.path) ? undefined : (workspacePath ?? resolveSessionWorkspace()),
    );
  },
}));
