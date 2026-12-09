import { create } from "zustand";
import { persist } from "zustand/middleware";

// Console 高度边界（展开时占面板比例）
export const CONSOLE_MIN_HEIGHT = 160;
export const CONSOLE_MAX_HEIGHT = 560;
export const CONSOLE_DEFAULT_HEIGHT = 280;

// 任务板状态筛选（对齐 tasks.json 任务状态机）
export type TaskBoardPhaseFilter = "all" | "todo" | "in_progress" | "done";

/** 团队主区视图：`messages` = 团队消息（群聊式，成员公开发言与协调事件）；
 *  `execution` = 成员执行流（每成员每轮的完整思考/工具/叙述过程）。 */
export type TeamChatView = "messages" | "execution";

// 日志级别
export type LogLevel = "all" | "info" | "warn" | "error" | "system";

interface AgentTeamUiState {
  // 布局
  consoleHeight: number;
  isConsoleExpanded: boolean;

  // Section 折叠状态（按团队 ID 隔离）
  collapsedSections: Record<string, string[]>; // teamId -> sectionId[]

  // 聚焦成员（用于筛选消息流）
  focusedAgentId: string | null;

  setFocusedAgentId: (id: string | null) => void;

  /** 主区视图：团队消息（群聊式，默认）/ 成员执行流（完整思考与工具过程）。 */
  chatView: TeamChatView;
  setChatView: (view: TeamChatView) => void;

  // 任务板
  taskBoardPhaseFilter: TaskBoardPhaseFilter;
  selectedTaskId: string | null;

  // 日志
  logLevel: LogLevel;
  logSearchQuery: string;
  isLogAutoScroll: boolean;

  // 布局动作
  setConsoleHeight: (height: number) => void;
  toggleConsoleExpanded: () => void;
  setConsoleExpanded: (expanded: boolean) => void;

  // Section 动作
  toggleSection: (teamId: string, sectionId: string) => void;
  isSectionCollapsed: (teamId: string, sectionId: string) => boolean;

  // 任务板动作
  setTaskBoardPhaseFilter: (filter: TaskBoardPhaseFilter) => void;
  setSelectedTaskId: (id: string | null) => void;

  // 日志动作
  setLogLevel: (level: LogLevel) => void;
  setLogSearchQuery: (query: string) => void;
  toggleLogAutoScroll: () => void;
}

const clamp = (value: number, min: number, max: number) =>
  Math.min(max, Math.max(min, value));

export const useAgentTeamUiStore = create<AgentTeamUiState>()(
  persist(
    (set, get) => ({
      consoleHeight: CONSOLE_DEFAULT_HEIGHT,
      isConsoleExpanded: false,

      collapsedSections: {},

      focusedAgentId: null,

      chatView: "messages",

      taskBoardPhaseFilter: "all",
      selectedTaskId: null,

      logLevel: "all",
      logSearchQuery: "",
      isLogAutoScroll: true,

      setConsoleHeight: (height) =>
        set({ consoleHeight: clamp(height, CONSOLE_MIN_HEIGHT, CONSOLE_MAX_HEIGHT) }),
      toggleConsoleExpanded: () =>
        set((state) => ({ isConsoleExpanded: !state.isConsoleExpanded })),
      setConsoleExpanded: (expanded) => set({ isConsoleExpanded: expanded }),

      toggleSection: (teamId, sectionId) =>
        set((state) => {
          const current = state.collapsedSections[teamId] || [];
          const next = current.includes(sectionId)
            ? current.filter((id) => id !== sectionId)
            : [...current, sectionId];
          return { collapsedSections: { ...state.collapsedSections, [teamId]: next } };
        }),
      isSectionCollapsed: (teamId, sectionId) => {
        const current = get().collapsedSections[teamId] || [];
        return current.includes(sectionId);
      },

      setFocusedAgentId: (id) =>
        set((state) => ({ focusedAgentId: state.focusedAgentId === id ? null : id })),

      setChatView: (view) => set({ chatView: view }),

      setTaskBoardPhaseFilter: (filter) => set({ taskBoardPhaseFilter: filter }),
      setSelectedTaskId: (id) =>
        set((state) => ({ selectedTaskId: state.selectedTaskId === id ? null : id })),

      setLogLevel: (level) => set({ logLevel: level }),
      setLogSearchQuery: (query) => set({ logSearchQuery: query }),
      toggleLogAutoScroll: () => set((state) => ({ isLogAutoScroll: !state.isLogAutoScroll })),
    }),
    {
      name: "ava-agent-team-ui",
      partialize: (state) => ({
        consoleHeight: state.consoleHeight,
        collapsedSections: state.collapsedSections,
        isConsoleExpanded: state.isConsoleExpanded,
      }),
    },
  ),
);
