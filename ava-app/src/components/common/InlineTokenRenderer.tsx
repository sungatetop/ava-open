import React, { useEffect, useMemo, useState } from "react";
import { Bot, Sparkles, FileText, Folder, Puzzle, Command } from "lucide-react";
import {
  splitBrowserElementTokens,
  splitPluginTokens,
  splitFileMentionTokens,
  fileMentionBasename,
  SLASH_COMMAND_NAMES,
  commandDisplayName,
} from "../../utils/mentionConstants";
import type { PluginInfo } from "../../types/plugin";
import { Tooltip } from "./Tooltip";

/**
 * 消息开头内置命令前缀（大小写不敏感）：chatStore 行首拦截后 /命令 前缀保留在消息里，
 * 渲染为独立命令 pill。前缀匹配（不要求尾随空格），与 chatStore 的 /goal 前缀拦截及
 * 输入框 tokenizer 对齐，避免 `/goalXxx` 被通用技能 token 整体吞成一个 pill。
 */
const BUILTIN_COMMAND_PREFIX_REGEX = new RegExp(`^\\/(${SLASH_COMMAND_NAMES.join("|")})`, "i");

interface InlineTokenRendererProps {
  content: string;
  /** 是否渲染为纯文本（false 时渲染为彩色 pill）。默认 true。 */
  disabled?: boolean;
}

// 插件 token → 显示名缓存（模块级单例，多消息实例共享一次请求）。
// `pluginId` → 插件显示名；`pluginId:skillName` → 技能显示名（对齐 MessageInput 的候选命名）。
let pluginNameCache: Map<string, string> | null = null;
let pluginNamesPromise: Promise<Map<string, string>> | null = null;

function loadPluginNames(): Promise<Map<string, string>> {
  pluginNamesPromise ??= import("../../api/plugins")
    .then((m) => m.pluginsApi.list())
    .then((res) => {
      const map = new Map<string, string>();
      const plugins = (res as { plugins?: PluginInfo[] }).plugins ?? [];
      for (const p of plugins) {
        map.set(p.id, p.displayName || p.name || p.id);
        for (const s of p.components?.skills ?? []) {
          map.set(`${p.id}:${s.name}`, s.title || s.name);
        }
      }
      pluginNameCache = map;
      return map;
    })
    .catch(() => new Map<string, string>());
  return pluginNamesPromise;
}

export const InlineTokenRenderer: React.FC<InlineTokenRendererProps> = ({ content, disabled }) => {
  const [, force] = useState(0);
  useEffect(() => {
    // 显示名异步解析：首帧回退显示原始 token，列表就绪后重渲染为友好名。
    if (pluginNameCache) return;
    void loadPluginNames().then(() => force((n) => n + 1));
  }, []);

  const nodes = useMemo(() => {
    const parts: React.ReactNode[] = [];
    let key = 0;

    /** 渲染 @xxx / /skill / #xxx（旧版）token pill（disabled 时保持纯文本）。 */
    const renderPlain = (text: string) => {
      if (!text) return;
      if (disabled) {
        parts.push(text);
        return;
      }
      // 匹配 @Name(agent_id=ID) / @xxx / /skill（斜杠协议） / #skill（旧版）。
      const regex = /(@[^(@\s]+(?:\([^)]*\))?|(?<!\S)\/(?!Plugin[:{])[\w:-]+|#[\w-]+)/g;
      let lastIndex = 0;
      let match: RegExpExecArray | null;
      while ((match = regex.exec(text)) !== null) {
        if (match.index > lastIndex) {
          parts.push(text.slice(lastIndex, match.index));
        }
        const token = match[0];
        if (token.startsWith("@")) {
          // @Name(agent_id=ID) 只渲染专家名称，隐藏 agent_id 元数据。
          const agent = token.match(/^@([^(\s]+)\(agent_id=[^)]+\)$/);
          const name = agent ? agent[1].trim() : token.replace(/[@()]/g, "");
          parts.push(
            <TokenPill key={key++} icon={<Bot size={11} />} label={`@${name}`} tone="agent" />,
          );
        } else if (token.startsWith("/")) {
          parts.push(
            <TokenPill key={key++} icon={<Sparkles size={11} />} label={token} tone="skill" />,
          );
        } else {
          // 旧版 #skill（历史消息兼容）。
          parts.push(
            <TokenPill key={key++} icon={<Sparkles size={11} />} label={token} tone="skill" />,
          );
        }
        lastIndex = match.index + token.length;
      }
      if (lastIndex < text.length) {
        parts.push(text.slice(lastIndex));
      }
    };

    /** 渲染文件/文件夹引用 pill：显示名取 basename（目录补 `/`），悬浮展示完整路径。 */
    const renderFileMentions = (text: string) => {
      if (!text) return;
      for (const seg of splitFileMentionTokens(text)) {
        if (seg.kind === "file_mention") {
          parts.push(
            <TokenPill
              key={key++}
              icon={seg.isDir ? <Folder size={11} /> : <FileText size={11} />}
              label={fileMentionBasename(seg.path, seg.isDir)}
              tone="file"
              title={seg.path}
              dataPath={seg.path}
            />,
          );
        } else {
          renderPlain(seg.value);
        }
      }
    };

    /** 渲染普通文本段：先切插件 token（机器元数据，禁用态也 pill 化），再切文件引用，最后走普通 token。 */
    const renderText = (text: string) => {
      if (!text) return;
      for (const seg of splitPluginTokens(text)) {
        if (seg.kind === "plugin") {
          const display = pluginNameCache?.get(seg.token) ?? seg.token;
          const prefix = seg.source === "slash" ? "/" : "#";
          parts.push(
            <TokenPill
              key={key++}
              icon={<Puzzle size={11} />}
              label={`${prefix}Plugin:{${display}}`}
              tone="plugin"
            />,
          );
        } else {
          renderFileMentions(seg.value);
        }
      }
    };

    // 行首内置命令（/goal 等）：先渲染为独立命令 pill（首字母大写显示名，绿色命令样式，
    // 与候选菜单一致），余文再走通用 token 渲染——指令与用户消息不混入同一个 pill。
    let body = content;
    const cmdMatch = content.match(BUILTIN_COMMAND_PREFIX_REGEX);
    if (cmdMatch) {
      parts.push(
        <TokenPill
          key={key++}
          icon={<Command size={11} />}
          label={commandDisplayName(cmdMatch[1])}
          tone="command"
        />,
      );
      body = content.slice(cmdMatch[0].length);
    }

    // 先切分 #BrowserElement:{JSON}（机器生成的 JSON 必须渲染为 pill，禁用态也不例外）。
    const segments = splitBrowserElementTokens(body);
    for (const seg of segments) {
      if (seg.kind === "browser_element") {
        const p = seg.payload;
        const label = `<${p.tagName || "el"}>`;
        parts.push(
          <TokenPill
            key={key++}
            icon={null}
            label={label}
            tone="browser"
            title={p.url}
          />,
        );
      } else {
        renderText(seg.value);
      }
    }
    return parts.length > 0 ? parts : [content];
  }, [content, disabled]);

  return <>{nodes}</>;
};

function TokenPill({
  icon,
  label,
  tone,
  title,
  dataPath,
}: {
  icon: React.ReactNode;
  label: string;
  tone: "agent" | "skill" | "command" | "file" | "browser" | "plugin";
  /** 可选悬浮提示（浏览器元素显示来源 URL，文件引用显示完整路径）。 */
  title?: string;
  /** 文件引用的完整路径（data-path 属性，供复制/检查定位）。 */
  dataPath?: string;
}) {
  const toneClass =
    tone === "agent"
      ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
      : tone === "skill"
        ? "bg-[var(--color-warning-subtle)] text-[var(--color-warning)]"
        : tone === "command"
          ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
          : tone === "browser" || tone === "plugin"
            ? "bg-[var(--color-info-subtle)] text-[var(--color-info)]"
            : "bg-[var(--color-bg-input)] text-[var(--color-text-secondary)]";
  return (
    <Tooltip
      content={title ?? ""}
      variant="multiline"
      side="top"
      disabled={!title}
      wrapperClassName="mx-0.5 inline-flex max-w-[240px] align-baseline"
    >
      <span
        {...(dataPath !== undefined ? { "data-type": "file", "data-path": dataPath } : {})}
        className={`inline-flex max-w-[240px] items-center gap-0.5 rounded-xs px-1 py-px align-baseline text-12 font-medium ${toneClass}`}
      >
        {icon}
        <span className="truncate">{label}</span>
      </span>
    </Tooltip>
  );
}
