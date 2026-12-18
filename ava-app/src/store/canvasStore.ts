import { create } from "zustand";
import { Artifact, ArtifactType } from "../types/canvas";

export type { Artifact, ArtifactType };

/**
 * Canvas 作用域：四个宿主视图（对话 / 管家 / 智能体团队 / 群聊）各持一份独立的
 * 标签集合与展开态，互不共享、互不污染（评审 S1）。团队与群聊按 id 细分，
 * 不同团队/不同群之间也彼此隔离。
 *
 * 宿主视图在挂载时调用 `setScope` 切到自己的作用域；`isOpen / artifacts /
 * activeArtifact` 这几个扁平字段始终是「当前作用域」的镜像，因此既有的
 * 命令式调用点（`useCanvasStore.getState().setArtifact(...)`）无需改造——
 * 它们天然作用于当前可见视图。
 */
export const CANVAS_SCOPE_CHAT = "chat";
export const CANVAS_SCOPE_BUTLER = "butler";
export const canvasScopeTeam = (teamId: string) => `team:${teamId}`;
export const canvasScopeGroup = (groupId: string) => `group:${groupId}`;

/** 单个作用域的画布状态。 */
interface CanvasSlice {
  isOpen: boolean;
  artifacts: Artifact[];
  activeArtifactId: string | null;
}

const EMPTY_SLICE: CanvasSlice = { isOpen: false, artifacts: [], activeArtifactId: null };

interface CanvasState extends CanvasSlice {
  /** 当前作用域的激活标签（artifacts + activeArtifactId 的派生冗余，保持既有 API） */
  activeArtifact: Artifact | null;
  /** 当前作用域键 */
  scope: string;
  /** 各作用域状态快照：切换作用域时整份换入换出，保证视图间彻底隔离 */
  scopes: Record<string, CanvasSlice>;
  /** 工作区文件树展开信号：文件产出型轮次完成后自增，CanvasView 收到即展开文件树（C-2）。 */
  treeRevealSeq: number;
  /** 展开画布并请求展开工作区文件树；保留当前前台标签，不抢占用户正在看的产物（C-2）。 */
  revealWorkspaceFiles: () => void;
  setScope: (scope: string) => void;
  toggleCanvas: () => void;
  setIsOpen: (isOpen: boolean) => void;
  setArtifact: (artifact: Artifact) => void;
  switchArtifact: (artifactId: string) => void;
  closeArtifact: (artifactId: string) => void;
}

function pickActive(slice: CanvasSlice): Artifact | null {
  return slice.artifacts.find((artifact) => artifact.id === slice.activeArtifactId) ?? null;
}

/** 作用域新快照 → 同时写回 scopes 镜像与当前扁平字段。 */
function withSlice(state: CanvasState, slice: CanvasSlice): Partial<CanvasState> {
  return {
    ...slice,
    activeArtifact: pickActive(slice),
    scopes: { ...state.scopes, [state.scope]: slice },
  };
}

export const useCanvasStore = create<CanvasState>((set) => ({
  ...EMPTY_SLICE,
  activeArtifact: null,
  scope: CANVAS_SCOPE_CHAT,
  scopes: {},
  treeRevealSeq: 0,

  revealWorkspaceFiles: () =>
    set((state) => ({
      ...withSlice(state, {
        isOpen: true,
        artifacts: state.artifacts,
        activeArtifactId: state.activeArtifactId,
      }),
      treeRevealSeq: state.treeRevealSeq + 1,
    })),

  setScope: (scope) =>
    set((state) => {
      if (scope === state.scope) return state;
      const slice = state.scopes[scope] ?? EMPTY_SLICE;
      return { scope, ...slice, activeArtifact: pickActive(slice) };
    }),

  toggleCanvas: () =>
    set((state) =>
      withSlice(state, {
        isOpen: !state.isOpen,
        artifacts: state.artifacts,
        activeArtifactId: state.activeArtifactId,
      }),
    ),

  setIsOpen: (isOpen) =>
    set((state) =>
      withSlice(state, { isOpen, artifacts: state.artifacts, activeArtifactId: state.activeArtifactId }),
    ),

  setArtifact: (artifact) =>
    set((state) => {
      const existingIndex = state.artifacts.findIndex((item) => item.id === artifact.id);
      const artifacts =
        existingIndex >= 0
          ? state.artifacts.map((item) => (item.id === artifact.id ? artifact : item))
          : [...state.artifacts, artifact];
      return withSlice(state, { isOpen: true, artifacts, activeArtifactId: artifact.id });
    }),

  switchArtifact: (artifactId) =>
    set((state) => {
      const exists = state.artifacts.some((artifact) => artifact.id === artifactId);
      return withSlice(state, {
        isOpen: exists || state.isOpen,
        artifacts: state.artifacts,
        // 切到不存在的标签时清空激活项，但保留画布开合（与既有行为一致）
        activeArtifactId: exists ? artifactId : null,
      });
    }),

  closeArtifact: (artifactId) =>
    set((state) => {
      const closingIndex = state.artifacts.findIndex((artifact) => artifact.id === artifactId);
      if (closingIndex < 0) return state;
      const artifacts = state.artifacts.filter((artifact) => artifact.id !== artifactId);
      // 关闭最后一个标签时保留当前开合态（空画布展示工作台首页），不再强制 isOpen=true；
      // 调用方也无需再补 if (artifacts.length === 0) setIsOpen(false)（评审 S2）。
      const nextActiveId =
        state.activeArtifactId === artifactId
          ? (artifacts[Math.max(0, closingIndex - 1)]?.id ?? null)
          : state.activeArtifactId;
      return withSlice(state, { isOpen: state.isOpen, artifacts, activeArtifactId: nextActiveId });
    }),
}));
