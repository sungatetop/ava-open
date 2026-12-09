// Canvas 默认页（工作台欢迎页）：以卡片形式呈现各个功能 tab。
// 空白欢迎页设计：功能工具标签卡片。
import {
  Folder,
  Globe,
  MessageSquarePlus,
  Layers,
  SquareTerminal,
  FileText,
} from "lucide-react";
import { useAppViewStore } from "../../store/appViewStore";

/** 功能 tab 类型（与 CanvasView openToolTab 一致）。 */
export type HomeToolType =
  | "file"
  | "browser"
  | "chat"
  | "terminal"
  | "review";

interface CanvasHomeViewProps {
  onOpenTool: (type: HomeToolType) => void;
  /** 是否显示「功能」工具卡片区（群资源等文件专用工作区隐藏，默认显示）。 */
  showTools?: boolean;
}

/** 功能卡片定义（图标 chip：tone-subtle 圆角底 + tone 图标，飞书新建菜单样式）。 */
const TOOL_CARDS: {
  type: HomeToolType | "orchestration";
  title: string;
  desc: string;
  icon: React.ReactNode;
  iconBg: string;
  iconColor: string;
}[] = [
  {
    type: "browser",
    title: "浏览器",
    desc: "浏览网页并抓取内容",
    icon: <Globe size={16} />,
    iconBg: "bg-[var(--tone-cyan-subtle)]",
    iconColor: "text-[var(--tone-cyan)]",
  },
  {
    type: "chat",
    title: "新会话",
    desc: "打开独立对话标签页",
    icon: <MessageSquarePlus size={16} />,
    iconBg: "bg-[var(--tone-blue-subtle)]",
    iconColor: "text-[var(--tone-blue)]",
  },
  {
    type: "orchestration",
    title: "编排",
    desc: "智能体流程可视化编排",
    icon: <Layers size={16} />,
    iconBg: "bg-[var(--tone-rose-subtle)]",
    iconColor: "text-[var(--tone-rose)]",
  },
  {
    type: "terminal",
    title: "终端",
    desc: "本地 Shell 命令行",
    icon: <SquareTerminal size={16} />,
    iconBg: "bg-[var(--color-bg-terminal)]",
    iconColor: "text-[var(--color-text-terminal)]",
  },
  {
    type: "review",
    title: "审查",
    desc: "Git 变更与 Diff 审阅",
    icon: <FileText size={16} />,
    iconBg: "bg-[var(--tone-amber-subtle)]",
    iconColor: "text-[var(--tone-amber)]",
  },
  {
    type: "file",
    title: "工作区文件",
    desc: "聚焦文件浏览与预览",
    icon: <Folder size={16} />,
    iconBg: "bg-[var(--tone-violet-subtle)]",
    iconColor: "text-[var(--tone-violet)]",
  },
];

export function CanvasHomeView({ onOpenTool, showTools = true }: CanvasHomeViewProps) {
  const setCurrentView = useAppViewStore((s) => s.setCurrentView);
  return (
    <div className="h-full overflow-y-auto bg-[var(--color-bg-app)] theme-transition">
      <div className="mx-auto w-full max-w-3xl px-8 py-10">
        {/* 标题区 */}
        <div className="mb-8 flex flex-col items-start gap-1">
          <div className="flex items-center gap-2 text-13 text-[var(--color-text-tertiary)]">
            <Folder size={15} />
            <span>工作台</span>
          </div>
          <h1 className="text-22 font-semibold leading-tight text-[var(--color-text-primary)]">
            开始你的创作
          </h1>
          <p className="text-13 leading-5 text-[var(--color-text-secondary)]">
            {showTools
              ? "选择一种工具类型打开新标签页，新建方式与顶部 + 按钮保持一致。"
              : "从右侧文件树浏览群资源文件。"}
          </p>
        </div>

        {/* 模块1: 功能工具标签（群资源等文件专用工作区隐藏） */}
        {showTools && (
          <section className="mb-8">
            <div className="mb-3 flex items-baseline justify-between">
              <h2 className="text-12 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
                功能
              </h2>
              <span className="text-11 text-[var(--color-text-tertiary)]">点击卡片打开新标签</span>
            </div>
            <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3">
              {TOOL_CARDS.map((card) => (
                <button
                  key={card.type}
                  type="button"
                  onClick={() => {
                    // 编排是顶层视图（非画布 tab），直接切换主导航。
                    if (card.type === "orchestration") setCurrentView("orchestration");
                    else onOpenTool(card.type);
                  }}
                  className="group flex flex-col items-start gap-2 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-3 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
                >
                  <div className={`grid h-8 w-8 place-items-center rounded-sm ${card.iconBg} ${card.iconColor}`}>
                    {card.icon}
                  </div>
                  <div className="flex flex-col gap-0.5">
                    <span className="text-13 font-medium text-[var(--color-text-primary)]">{card.title}</span>
                    <span className="text-11 leading-4 text-[var(--color-text-tertiary)]">{card.desc}</span>
                  </div>
                </button>
              ))}
            </div>
          </section>
        )}
      </div>
    </div>
  );
}
