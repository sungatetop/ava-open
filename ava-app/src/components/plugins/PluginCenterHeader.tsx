// 插件中心主页外壳：标题区 + 按 Tab 变化的操作按钮 + Tab/搜索栏。
// 从 PluginCenterView 抽出（P1-2 文件规模治理），纯展示 + 回调。
import { Plus, Search, Settings, Upload } from "lucide-react";
import type { PluginCenterTab } from "./pluginCenterData";
import { TABS } from "./pluginCenterUi";

const SEARCH_PLACEHOLDER: Record<PluginCenterTab, string> = {
  plugins: "搜索插件…",
  skills: "搜索技能名称或描述…",
  mcps: "搜索 MCP Server…",
};

export function PluginCenterHeader({
  tab,
  chip,
  search,
  counts,
  onTab,
  onSearch,
  onSearchSubmit,
  onAddMcp,
  onImportSkill,
  onCreateSkill,
  onManage,
}: {
  tab: PluginCenterTab;
  chip: string;
  search: string;
  counts: Record<PluginCenterTab, number>;
  onTab: (next: PluginCenterTab) => void;
  onSearch: (value: string) => void;
  onSearchSubmit: () => void;
  onAddMcp: () => void;
  onImportSkill: () => void;
  onCreateSkill: () => void;
  onManage: () => void;
}) {
  return (
    <>
      {/* 头部 */}
      <div className="flex items-start gap-4 px-8 pt-7">
        <div>
          <h1 className="text-22 font-semibold tracking-tight text-[var(--color-text-primary)]">插件中心</h1>
          <p className="mt-1.5 text-13 text-[var(--color-text-secondary)]">
            插件、技能与 MCP 的统一入口：发现、安装、启用，扩展 Ava 的能力边界。
          </p>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-2.5">
          {tab === "mcps" && (
            <button className="btn btn-primary" onClick={onAddMcp}>
              <Plus size={14} /> 添加 Server
            </button>
          )}
          {tab === "skills" && (
            <>
              <button className="btn btn-secondary" onClick={onImportSkill}>
                <Upload size={14} /> 导入技能
              </button>
              <button className="btn btn-secondary" onClick={onCreateSkill}>
                <Plus size={14} /> 新建技能
              </button>
            </>
          )}
          <button className="btn btn-ghost" onClick={onManage}>
            <Settings size={14} /> 管理
          </button>
        </div>
      </div>

      {/* Tab + 搜索 */}
      <div className="mt-4 border-b border-[var(--color-border-default)] px-8">
        <div className="flex items-center gap-1">
          {TABS.map((t) => (
            <button
              key={t.id}
              className={`tab-btn ${tab === t.id ? "active" : ""}`}
              onClick={() => onTab(t.id)}
            >
              {t.icon} {t.label} <span className="tab-count">{counts[t.id]}</span>
            </button>
          ))}
          <div className="search-bar mb-2 ml-auto min-w-0">
            <Search size={15} />
            <input
              value={search}
              onChange={(e) => onSearch(e.target.value)}
              placeholder={SEARCH_PLACEHOLDER[tab]}
              onKeyDown={(e) => {
                // SkillHub 远端检索只在技能 Tab 的 SkillHub chip 下回车触发。
                if (e.key === "Enter" && tab === "skills" && chip === "SkillHub") onSearchSubmit();
              }}
            />
          </div>
        </div>
      </div>
    </>
  );
}
