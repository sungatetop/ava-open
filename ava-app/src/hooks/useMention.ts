import { useEffect, useMemo, useRef, useState } from "react";
import type { SuggestionItem } from "../components/chat/input/SuggestionMenu";

export interface MentionQuery {
  trigger: "@" | "#" | "/";
  query: string;
  start: number;
  end: number;
}

interface UseMentionOptions {
  /** @ 候选（专家智能体） */
  agents: SuggestionItem[];
  /** / 候选的技能/插件部分（与 commands 合并为「命令 / 技能 / 插件」列表） */
  skills: SuggestionItem[];
  /** / 候选的命令部分（如 /goal，本地拦截执行） */
  commands?: SuggestionItem[];
  /** / 候选的快捷指令部分（用户自定义提示词模板，位于内置命令之后、技能之前） */
  quickCommands?: SuggestionItem[];
  /** # 文件/文件夹候选搜索（异步，内部 150ms debounce）；缺省时 # 无候选 */
  searchFiles?: (query: string) => Promise<SuggestionItem[]>;
}

/** @ / # / / 触发状态机：维护查询上下文、过滤候选、键盘选中。 */
export function useMention({ agents, skills, commands = [], quickCommands = [], searchFiles }: UseMentionOptions) {
  const [query, setQuery] = useState<MentionQuery | null>(null);
  const [selectedIndex, setSelectedIndex] = useState(0);
  // # 文件候选（异步搜索结果，150ms debounce）。
  const [fileItems, setFileItems] = useState<SuggestionItem[]>([]);

  useEffect(() => {
    if (query?.trigger !== "#" || !searchFiles) {
      setFileItems([]);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      searchFiles(query.query)
        .then((items) => {
          if (!cancelled) setFileItems(items);
        })
        .catch(() => {
          if (!cancelled) setFileItems([]);
        });
    }, 150);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query?.trigger, query?.query, searchFiles]);

  const allItems = useMemo(() => {
    if (!query) return [];
    if (query.trigger === "#") return fileItems;
    // / 合并「命令 + 快捷指令 + 技能 + 插件」候选（命令在前，与 chatStore 拦截边界一致）。
    const source = query.trigger === "@" ? agents : [...commands, ...quickCommands, ...skills];
    const q = query.query.toLowerCase();
    return source.filter(
      (it) => !q || it.name.toLowerCase().includes(q) || (it.subtitle ?? "").toLowerCase().includes(q),
    );
  }, [query, agents, skills, commands, quickCommands, fileItems]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [query?.query, query?.trigger]);

  const handleQueryChange = (ctx: MentionQuery | null) => {
    setQuery(ctx);
    setSelectedIndex(0);
  };

  const handleKeyDown = (e: React.KeyboardEvent): boolean => {
    if (!query || allItems.length === 0) return false;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIndex((i) => (i + 1) % allItems.length);
      return true;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIndex((i) => (i - 1 + allItems.length) % allItems.length);
      return true;
    }
    if (e.key === "Enter" || e.key === "Tab") {
      const item = allItems[selectedIndex];
      if (item) {
        e.preventDefault();
        select(item);
        return true;
      }
    }
    if (e.key === "Escape") {
      e.preventDefault();
      setQuery(null);
      return true;
    }
    return false;
  };

  /** 选中候选：把触发符所在 range（start/end）一并交给回调，便于用 token 替换触发符。 */
  const select = (item: SuggestionItem) => {
    const range = query ? { start: query.start, end: query.end } : undefined;
    onSelectRef.current?.(item, range);
    setQuery(null);
  };

  const onSelectRef = useRef<((item: SuggestionItem, range?: { start: number; end: number }) => void) | null>(null);

  return {
    query,
    items: allItems,
    selectedIndex,
    setSelectedIndex,
    handleQueryChange,
    handleKeyDown,
    select,
    setOnSelect: (fn: (item: SuggestionItem, range?: { start: number; end: number }) => void) => {
      onSelectRef.current = fn;
    },
  };
}
