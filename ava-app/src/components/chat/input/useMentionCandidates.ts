import { useCallback, useEffect, useMemo, useState } from "react";
import type { MutableRefObject } from "react";
import { filesApi } from "../../../api/files";
import type { Workspace } from "../../../api/workspaces";
import { useMention } from "../../../hooks/useMention";
import { useQuickCommandStore } from "../../../store/quickCommandStore";
import { expandQuickCommandTemplate } from "../../../utils/quickCommandTemplate";
import type { PluginInfo } from "../../../types/plugin";
import type { MentionNode } from "./ContentEditableMentionInput";
import type { SuggestionItem } from "./SuggestionMenu";

/** 由外部（候选菜单 / 语音插入）调用的插入 mention 方法。 */
type InsertMentionFn = (node: MentionNode, range?: { start: number; end: number }) => void;

/**
 * mention 候选装配：@ 广场专家智能体 / # 技能与插件 / / 斜杠命令与快捷指令 / # 文件搜索。
 * 候选加载（agents/skills/plugins）与快捷指令同步均在此完成；选中项经 insertMentionRef
 * 插入输入框光标处。
 */
export function useMentionCandidates({
  insertMentionRef,
  currentWorkspace,
}: {
  insertMentionRef: MutableRefObject<InsertMentionFn | null>;
  currentWorkspace: Workspace | null;
}) {
  // mention 候选：广场专家智能体 + 技能。
  const [agentItems, setAgentItems] = useState<SuggestionItem[]>([]);
  const [skillItems, setSkillItems] = useState<SuggestionItem[]>([]);

  // 加载 mention 候选：广场专家智能体 + 技能 + 插件。
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const [agentsRes, skillsRes, pluginsRes] = await Promise.all([
          import("../../../api/agents").then((m) => m.agentsApi.list()),
          import("../../../api/skills").then((m) => m.skillsApi.list()),
          import("../../../api/plugins").then((m) => m.pluginsApi.list()),
        ]);
        if (cancelled) return;
        setAgentItems(
          (agentsRes as { agent_type: string; agent_name: string; agent_role?: string }[]).map((a) => ({
            id: a.agent_type,
            name: a.agent_name,
            subtitle: a.agent_role,
            type: "agent" as const,
          })),
        );
        const skills = (skillsRes as { skills?: { name: string; description?: string }[] }).skills ?? [];
        const skillItems: SuggestionItem[] = skills.map((s) => ({
          id: s.name,
          name: s.name,
          subtitle: s.description,
          type: "skill" as const,
        }));
        // 插件候选：已启用插件本身 + 其组件技能，并入 # 候选。
        const plugins = (pluginsRes as { plugins?: PluginInfo[] }).plugins ?? [];
        for (const p of plugins) {
          if (!p.enabled) continue;
          const pluginName = p.displayName || p.name || p.id;
          const skillsCount = p.components?.skills?.length ?? 0;
          // 整个插件
          skillItems.push({
            id: p.id,
            name: pluginName,
            subtitle: `${p.description || ""}${skillsCount ? ` (${skillsCount} 个技能)` : ""}`.trim(),
            type: "plugin",
          });
          // 插件内每个技能
          for (const s of p.components?.skills ?? []) {
            const skillName = s.title || s.name;
            skillItems.push({
              id: `${p.id}:${s.name}`,
              name: skillName,
              subtitle: `${pluginName} - ${s.description || ""}`,
              type: "plugin",
            });
          }
        }
        setSkillItems(skillItems);
      } catch (err) {
        console.error("[input] 加载 mention 候选失败:", err);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // 斜杠命令候选（/ 触发）：/goal 目标模式、/swarm 多智能体、/plan 权限模式、/compact 压缩。
  const commandItems: SuggestionItem[] = [
    { id: "/goal", name: "/goal", subtitle: "设定/管理长期目标（edit/pause/resume/clear）", type: "command" },
    { id: "/swarm", name: "/swarm", subtitle: "多智能体协同", type: "command" },
    { id: "/plan", name: "/plan", subtitle: "权限模式：plan 只读探索 / off 恢复逐次审批 / status 查询", type: "command" },
    { id: "/compact", name: "/compact", subtitle: "压缩历史对话上下文", type: "command" },
  ];

  // 快捷指令候选（/ 触发）：用户自定义提示词模板，选中后展开进输入框（见 onSelect）。
  // 全局 store 单次加载，设置页增删改后自动同步。
  const quickCommands = useQuickCommandStore((s) => s.items);
  const ensureQuickCommands = useQuickCommandStore((s) => s.ensure);
  useEffect(() => {
    void ensureQuickCommands();
  }, [ensureQuickCommands]);

  const quickCommandItems = useMemo<SuggestionItem[]>(
    () =>
      quickCommands
        .filter((c) => c.enabled)
        .map((c) => ({
          id: c.id,
          name: c.name,
          subtitle: c.description ? `${c.title} · ${c.description}` : c.title,
          type: "quick_command" as const,
        })),
    [quickCommands],
  );

  // # 文件/文件夹候选搜索（useMention 内部 150ms debounce 调用）。
  const searchFiles = useCallback(
    async (query: string): Promise<SuggestionItem[]> => {
      try {
        const res = await filesApi.search(query, currentWorkspace?.path);
        return (res.entries ?? []).map((e) => ({
          id: `file:${e.path}`,
          name: e.type === "directory" ? `${e.name}/` : e.name,
          subtitle: e.path,
          type: "file" as const,
          path: e.path,
          isDir: e.type === "directory",
        }));
      } catch {
        return [];
      }
    },
    [currentWorkspace?.path],
  );

  const mention = useMention({
    agents: agentItems,
    skills: skillItems,
    commands: commandItems,
    quickCommands: quickCommandItems,
    searchFiles,
  });

  // 插件 token → 显示名解析：利用 # 候选中的 plugin 项（id=token, name=显示名）。
  const pluginNameResolver = useMemo(() => {
    const map = new Map<string, string>();
    for (const it of skillItems) {
      if (it.type === "plugin") map.set(it.id, it.name);
    }
    return (token: string) => map.get(token);
  }, [skillItems]);

  mention.setOnSelect((item, range) => {
    if (item.type === "command") {
      // 斜杠命令：插入命令文本（含尾随空格），由 chatStore 拦截执行。
      insertMentionRef.current?.(
        {
          type: "command",
          id: item.id,
          name: item.name,
        },
        range,
      );
      return;
    }
    if (item.type === "quick_command") {
      // 快捷指令：把模板展开进输入框（替换掉 `/name` 触发文本），`{+}` 处留空并落光标。
      // 展开即纯文本，发送链路无需二次解释——消息内容与输入内容完全一致。
      const cmd = quickCommands.find((c) => c.id === item.id);
      if (!cmd) return;
      const { text, caretOffset } = expandQuickCommandTemplate(cmd.template);
      insertMentionRef.current?.(
        {
          type: "text",
          id: `quick-command-${cmd.id}`,
          name: cmd.title,
          plainText: text,
          caretOffset,
        },
        range,
      );
      return;
    }
    if (item.type === "file") {
      // 文件/文件夹引用：插入 `#path` token（含空格路径加引号、目录尾随 `/`），
      // 渲染为按文件名显示的 file pill。
      insertMentionRef.current?.(
        {
          type: "file",
          id: item.id,
          name: item.name,
          filePath: item.path,
          isDir: item.isDir,
        },
        range,
      );
      return;
    }
    if (item.type === "plugin") {
      // 插件 token：整个插件用 pluginId；插件技能用 pluginId:skillName。
      insertMentionRef.current?.(
        {
          type: "plugin",
          id: item.id,
          name: item.name,
          pluginToken: item.id,
        },
        range,
      );
      return;
    }
    insertMentionRef.current?.(
      {
        type: item.type === "agent" ? "mention" : "skill",
        id: item.id,
        name: item.name,
        mentionType: item.type === "agent" ? "agent_id" : undefined,
      },
      range,
    );
  });

  return { mention, pluginNameResolver };
}
