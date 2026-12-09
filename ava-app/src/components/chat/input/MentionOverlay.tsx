import { PopoverPanel } from "../../common/PopoverPanel";
import { SuggestionMenu, type SuggestionItem } from "./SuggestionMenu";

interface MentionOverlayProps {
  trigger: "@" | "#" | "/";
  items: SuggestionItem[];
  selectedIndex: number;
  onSelect: (item: SuggestionItem) => void;
  onHover: (index: number) => void;
  /** 覆盖默认标题（如群聊场景显示「提及群成员」）。 */
  title?: string;
}

/** @ / # 候选下拉浮层，宽度与输入区一致。 */
export function MentionOverlay({ trigger, items, selectedIndex, onSelect, onHover, title }: MentionOverlayProps) {
  const heading =
    title ?? (trigger === "@" ? "召唤专家智能体" : trigger === "/" ? "命令 / 技能 / 插件" : "引用文件 / 文件夹");
  return (
    <PopoverPanel
      open
      dir="up"
      className="absolute left-0 right-0 bottom-full z-[var(--z-dropdown)] mb-3"
    >
      <div className="mb-1 px-1 text-11 font-medium tracking-wide text-[var(--color-text-tertiary)]">
        {heading}
      </div>
      <SuggestionMenu items={items} selectedIndex={selectedIndex} onSelect={onSelect} onHover={onHover} />
    </PopoverPanel>
  );
}
