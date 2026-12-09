// 会话工作面板 Canvas 标签页：上部固定 todo 清单 + 下部 Tab（链接/产物）。
// 数据从 chatStore 实时派生（仅主 Agent）；产物区为会话级多轮「Present 显式交付」
// 汇总（与本轮交付卡片同口径，中间产物不列示）；标签由主对话区在有 todo 时自动
// 创建，关闭后可经 ChatHeader 的「工作面板」按钮手动打开/回前台。
import { useMemo } from "react";
import { useChatStore } from "../../../store/chatStore";
import { useWorkPanelStore } from "../../../store/workPanelStore";
import { useCanvasStore } from "../../../store/canvasStore";
import { extractSessionWork } from "../../../utils/sessionWorkExtractor";
import { TodoPanel } from "../worklog/TodoPanel";
import { WorkTabBar } from "./WorkTabBar";
import { LinksSection } from "./LinksSection";
import { GeneratedSection } from "./GeneratedSection";

/** 工作面板 Canvas 标签 id（全局唯一）。 */
export const WORK_PANEL_ARTIFACT_ID = "work-panel";

/** 创建/激活工作面板标签（固定 id，重复调用只切到前台，不新增 tab）。 */
export function openWorkPanelTab(): void {
  useCanvasStore.getState().setArtifact({
    id: WORK_PANEL_ARTIFACT_ID,
    title: "工作面板",
    type: "work_panel",
    content: "",
  });
}

export function WorkPanelArtifact() {
  const activeTab = useWorkPanelStore((s) => s.activeTab);
  const setActiveTab = useWorkPanelStore((s) => s.setActiveTab);
  const todos = useChatStore((s) => s.todos);
  const messages = useChatStore((s) => s.messages);
  const turnDeliverables = useChatStore((s) => s.turnDeliverables);

  const work = useMemo(
    () => extractSessionWork(messages, turnDeliverables),
    [messages, turnDeliverables],
  );
  const counts = useMemo(
    () => ({ links: work.links.length, generated: work.generated.length }),
    [work],
  );

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden bg-[var(--color-bg-panel)] theme-transition">
      {/* 上部固定：todo 清单（todo 为空时保留摘要行占位，避免下方 Tab 栏跳动） */}
      <div className="shrink-0 px-2 pb-2 pt-2">
        <TodoPanel todos={todos} />
      </div>

      {/* 下部：Tab 栏 + 可滚动内容区 */}
      <div className="flex min-h-0 flex-1 flex-col">
        <WorkTabBar activeTab={activeTab} counts={counts} onChange={setActiveTab} />
        <div className="min-h-0 flex-1 overflow-y-auto">
          {activeTab === "links" && <LinksSection links={work.links} />}
          {activeTab === "generated" && <GeneratedSection artifacts={work.generated} />}
        </div>
      </div>
    </div>
  );
}
