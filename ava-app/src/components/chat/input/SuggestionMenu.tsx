import { Fragment } from "react";
import { Sparkles, Boxes, Command, FileText, Folder, Zap } from "lucide-react";
import { commandDisplayName } from "../../../utils/mentionConstants";

export interface SuggestionItem {
  id: string;
  name: string;
  subtitle?: string;
  type: "agent" | "skill" | "plugin" | "command" | "quick_command" | "file";
  /** 文件候选（type = "file"）：工作区相对路径与目录标记。 */
  path?: string;
  isDir?: boolean;
}

interface SuggestionMenuProps {
  items: SuggestionItem[];
  selectedIndex: number;
  onSelect: (item: SuggestionItem) => void;
  onHover: (index: number) => void;
}

/** 命令/快捷指令/技能/插件候选名的 pill 配色，与输入栏 mention-editor 内 pill 颜色约定一致。 */
const PILL_CLASS: Record<"command" | "quick_command" | "skill" | "plugin", string> = {
  command: "bg-[var(--color-success-subtle)] text-[var(--color-success)]",
  quick_command: "bg-[var(--tone-violet-subtle)] text-[var(--tone-violet)]",
  skill: "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]",
  plugin: "bg-[var(--color-info-subtle)] text-[var(--color-info)]",
};

/**
 * 候选分组序：内置命令 → 快捷指令 → 技能/插件。
 * 相邻项分组序不同即插一条分割线（过滤后只剩单组时自然无线）。
 */
const GROUP_RANK: Record<SuggestionItem["type"], number> = {
  command: 0,
  quick_command: 1,
  skill: 2,
  plugin: 2,
  agent: 3,
  file: 3,
};

/** 通用建议菜单（@专家 / #文件 / /命令 候选下拉），宽度与输入区一致、列表固定高度滚动。 */
export function SuggestionMenu({ items, selectedIndex, onSelect, onHover }: SuggestionMenuProps) {
  return (
    <div className="w-full overflow-hidden rounded-sm bg-[var(--color-bg-panel)] shadow-[var(--shadow-xl)] theme-transition">
      <div className="max-h-64 overflow-y-auto py-1 custom-scrollbar">
        {items.length === 0 ? (
          <div className="px-3 py-2 text-sm text-[var(--color-text-tertiary)]">无匹配项</div>
        ) : (
          items.map((item, i) => {
            const selected = i === selectedIndex;
            // 分组间的分割线：仅出现在相邻项分组序变化处（如命令 → 快捷指令 → 技能）。
            const showDivider = i > 0 && GROUP_RANK[items[i - 1].type] !== GROUP_RANK[item.type];
            const isPill =
              item.type === "command" ||
              item.type === "quick_command" ||
              item.type === "skill" ||
              item.type === "plugin";
            return (
              <Fragment key={item.id}>
                {showDivider && <div className="mx-2 my-1 border-t border-[var(--color-border-subtle)]" />}
                <button
                  onMouseDown={(e) => {
                    e.preventDefault();
                    onSelect(item);
                  }}
                  onMouseEnter={() => onHover(i)}
                  className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm transition-colors ${
                    selected ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]" : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  <span className="shrink-0">
                    {item.type === "agent" ? (
                      // 智能体候选头像：首字母圆徽章（对齐团队/群聊成员头像形态）。
                      <span className="flex h-5 w-5 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-10 font-semibold text-[var(--color-accent)]">
                        {item.name.slice(0, 1).toUpperCase()}
                      </span>
                    ) : item.type === "plugin" ? (
                      <Boxes size={14} />
                    ) : item.type === "command" ? (
                      <Command size={14} />
                    ) : item.type === "quick_command" ? (
                      <Zap size={14} />
                    ) : item.type === "file" ? (
                      item.isDir ? <Folder size={14} /> : <FileText size={14} />
                    ) : (
                      <Sparkles size={14} />
                    )}
                  </span>
                  {isPill ? (
                    <span className={`truncate rounded-xs px-1.5 py-px text-12 leading-[1.6] ${PILL_CLASS[item.type as "command" | "quick_command" | "skill" | "plugin"]}`}>
                      {item.type === "command"
                        ? commandDisplayName(item.name)
                        : item.type === "quick_command"
                          ? `/${item.name}`
                          : item.name}
                    </span>
                  ) : (
                    <span className="truncate font-medium">{item.name}</span>
                  )}
                  {item.subtitle && (
                    // 限宽截断：subtitle（如成员背景说明）不挤压左侧名称。
                    <span className="ml-auto max-w-[50%] truncate text-11 text-[var(--color-text-tertiary)]">{item.subtitle}</span>
                  )}
                </button>
              </Fragment>
            );
          })
        )}
      </div>
    </div>
  );
}
