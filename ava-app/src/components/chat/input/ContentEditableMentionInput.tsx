import { useEffect, useRef } from "react";
import {
  MENTION_REGEX,
  SKILL_REGEX,
  SLASH_SKILL_REGEX,
  splitBrowserElementTokens,
  splitPluginTokens,
  splitFileMentionTokens,
  serializeBrowserElementToken,
  fileMentionBasename,
  formatFileMention,
  commandDisplayName,
  matchBuiltinCommand,
  type BrowserElementPayload,
} from "../../../utils/mentionConstants";

export interface MentionNode {
  type: "mention" | "skill" | "plugin" | "command" | "browser_element" | "file" | "text";
  id: string;
  name: string;
  mentionType?: "agent_id";
  /** 插件 token 内容（`pluginId` 或 `pluginId:skillName`），用于序列化回 `/Plugin:{...}`。 */
  pluginToken?: string;
  /** 文件引用路径（type = "file"），序列化为 `#path` / `#"path with spaces"`（目录尾随 `/`）。 */
  filePath?: string;
  /** 文件引用是否为目录（type = "file"）。 */
  isDir?: boolean;
  /**
   * 纯文本内容（type = "text" 时使用，如语音听写转写文本）：
   * 在光标处原样插入，不做 token 渲染。
   */
  plainText?: string;
  /**
   * 插入后光标落点（相对 `plainText` 起点的偏移；缺省落在插入文本末尾）。
   * 快捷指令模板展开用：`{+}` 占位处留空，光标落在该位置供用户直接补参数。
   */
  caretOffset?: number;
  /** browser_element 字段（type = "browser_element" 时使用）。 */
  tagName?: string;
  selector?: string;
  url?: string;
  text?: string;
  xpath?: string;
  outerHTML?: string;
  innerText?: string;
}

interface ContentEditableMentionInputProps {
  value: string;
  onChange: (value: string) => void;
  /** 光标位置变化 / 输入变化时回调，用于触发 @/#// 候选菜单。 */
  onQuery?: (ctx: { trigger: "@" | "#" | "/"; query: string; start: number; end: number } | null) => void;
  placeholder?: string;
  onKeyDown?: (e: React.KeyboardEvent) => void;
  /** 由外部（候选菜单）调用的插入 mention 方法。 */
  insertMentionRef?: React.MutableRefObject<
    ((node: MentionNode, range?: { start: number; end: number }) => void) | null
  >;
  /** 插件 token → 展示名解析（如 `pluginId:skillName` → 插件/技能显示名），缺省回退 token。 */
  pluginNameResolver?: (token: string) => string | undefined;
  /** 粘贴文件回调（截图 / 复制的图片）：检出剪贴板文件后交由上层上传为附件。 */
  onPasteFiles?: (files: File[]) => void;
}

function escapeHtml(s: string): string {
  // 文本段中的换行渲染为 <br>（与 Shift+Enter 的浏览器默认换行节点一致）：
  // contenteditable 默认 white-space:normal 下文本节点内的 \n 视觉折叠为空格，
  // 不转 br 会导致粘贴多行文本显示丢行（序列化往返由 serializeNode 补全）。
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/\n/g, "<br>");
}

function escapeAttr(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/"/g, "&quot;");
}

/** 把 token 文本解析为 DOM 片段（@/# → 不可编辑 pill）。 */
/** 斜杠命令 token：`/command`（命令区行首）。 */
const COMMAND_REGEX = /^\/([\w-]+)/;

/** 渲染 #BrowserElement:{JSON} 为不可编辑 pill block。 */
function browserPillHTML(payload: BrowserElementPayload): string {
  const tagName = payload.tagName || "el";
  const label = `<${tagName}>`;
  const attrs = [
    'data-type="browser_element"',
    `data-name="${escapeAttr(tagName)}"`,
    `data-tag-name="${escapeAttr(payload.tagName || "")}"`,
    `data-selector="${escapeAttr(payload.selector || "")}"`,
    `data-url="${escapeAttr(payload.url || "")}"`,
  ];
  if (payload.xpath) attrs.push(`data-xpath="${escapeAttr(payload.xpath)}"`);
  if (payload.text) attrs.push(`data-text="${escapeAttr(payload.text)}"`);
  if (payload.outerHTML) attrs.push(`data-outer-html="${escapeAttr(payload.outerHTML)}"`);
  if (payload.innerText) attrs.push(`data-inner-text="${escapeAttr(payload.innerText)}"`);
  const title = payload.selector || payload.url || "";
  // 同 filePillHTML：注入的 HTML 字符串无法挂 React Tooltip，保留原生 title 作全文通道。
  return `<span class="browser-pill" contenteditable="false" ${attrs.join(" ")}${
    title ? ` title="${escapeAttr(title)}"` : ""
  }>${escapeHtml(label)}</span>`;
}

/** 渲染插件 token pill：`data-source` 标记协议来源（斜杠新协议 / hash 旧版兼容），决定序列化形态。 */
function pluginPillHTML(
  token: string,
  source: "slash" | "hash",
  pluginNameResolver: ((token: string) => string | undefined) | undefined,
): string {
  // 展示名：优先用解析器取插件/技能显示名，缺省回退原始 token。
  const display = pluginNameResolver?.(token) ?? token;
  return `<span class="plugin-pill" contenteditable="false" data-type="plugin" data-source="${source}" data-token="${escapeAttr(token)}" data-name="${escapeAttr(display)}">${escapeHtml(display)}</span>`;
}

/** 渲染技能 token pill（source = "slash" 为新协议 `/name`，缺省为旧版 `#name` 兼容）。 */
function skillPillHTML(name: string, source: "slash" | "hash"): string {
  const prefix = source === "slash" ? "/" : "#";
  return `<span class="skill-pill" contenteditable="false" data-type="skill" data-source="${source}" data-id="${escapeAttr(name)}" data-name="${escapeAttr(name)}">${escapeHtml(prefix + name)}</span>`;
}

/** 渲染文件/文件夹引用 pill：显示名取 basename（目录补 `/`），完整路径存 data-path 并作悬浮提示。
 *  注：pill 是注入 contenteditable 的 HTML 字符串，无法挂 React Tooltip，故保留原生 title 作全文通道。 */
function filePillHTML(path: string, isDir: boolean): string {
  return `<span class="file-pill" contenteditable="false" data-type="file" data-path="${escapeAttr(path)}" data-is-dir="${isDir ? "true" : "false"}" title="${escapeAttr(path)}">${escapeHtml(fileMentionBasename(path, isDir))}</span>`;
}

/** @专家 / /技能（新）/ #技能（旧）联合匹配（不含插件与文件 token，由上层先行切分）。 */
const COMBINED_MENTION_SKILL_REGEX = new RegExp(
  `(${MENTION_REGEX.source}|${SLASH_SKILL_REGEX.source}|${SKILL_REGEX.source})`,
  "g",
);

/** 渲染不含插件/文件 token 的文本段（@专家 / /技能 / #技能旧版 → 不可编辑 pill）。 */
function tokenizeMentionSkill(text: string): string {
  let html = "";
  let lastIndex = 0;
  COMBINED_MENTION_SKILL_REGEX.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = COMBINED_MENTION_SKILL_REGEX.exec(text)) !== null) {
    html += escapeHtml(text.slice(lastIndex, m.index));
    const token = m[0];
    if (token.startsWith("@")) {
      const mm = MENTION_REGEX.exec(token);
      MENTION_REGEX.lastIndex = 0;
      if (mm) {
        const name = mm[1].trim();
        const id = mm[3];
        html += `<span class="mention-pill" contenteditable="false" data-type="mention" data-mention-type="agent_id" data-id="${escapeAttr(id)}" data-name="${escapeAttr(name)}">${escapeHtml(name)}</span>`;
      } else {
        html += escapeHtml(token);
      }
    } else if (token.startsWith("/")) {
      // 斜杠协议技能 token（lookahead 已排除 /Plugin: 前缀）。
      const mm = SLASH_SKILL_REGEX.exec(token);
      SLASH_SKILL_REGEX.lastIndex = 0;
      html += mm ? skillPillHTML(mm[1], "slash") : escapeHtml(token);
    } else {
      // 旧版 #技能（历史文本兼容渲染）。
      const mm = SKILL_REGEX.exec(token);
      SKILL_REGEX.lastIndex = 0;
      html += mm ? skillPillHTML(mm[1], "hash") : escapeHtml(token);
    }
    lastIndex = m.index + token.length;
  }
  html += escapeHtml(text.slice(lastIndex));
  return html;
}

/** 渲染不含 #BrowserElement token 的纯文本段：插件 → 文件引用 → @/技能，逐层切分 pill 化。 */
function tokenizePlain(
  text: string,
  pluginNameResolver: ((token: string) => string | undefined) | undefined,
  isFirstSegment: boolean,
): string {
  // 命令区：行首以 / 开头的**内置命令**渲染为 command pill（如 Goal），仅包裹命令
  // 本身，命名的尾随空格/后续文本继续走 token 解析，保证 serializeElement 与 value
  // 一致、光标可落在命令之后继续输入目标；非内置的行首 /name 落入下方技能 token。
  if (isFirstSegment) {
    const cmdMatch = text.match(COMMAND_REGEX);
    if (cmdMatch && cmdMatch.index === 0) {
      // 内置命令按前缀命中（对齐 chatStore /goal 拦截与消息渲染）：`/goalXxx` 也渲染为
      // 独立命令 pill + 余文，避免整体吞成一个 skill pill 把指令与用户消息混在一起。
      const builtin = matchBuiltinCommand(cmdMatch[1]);
      if (builtin) {
        const rest = text.slice(1 + builtin.length);
        // 显示名首字母大写（与候选菜单一致）；data-name 存规范命令名，序列化往返不变。
        const pill = `<span class="command-pill" contenteditable="false" data-type="command" data-name="${escapeAttr(builtin)}">${escapeHtml(commandDisplayName(builtin))}</span>`;
        return pill + tokenizePlain(rest, pluginNameResolver, false);
      }
    }
  }
  let html = "";
  // 第一层：插件 token（斜杠新协议 + 旧版 hash 兼容）——必须优先切分，避免
  // `#Plugin:{...}` / `/Plugin:{...}` 被文件/技能 token 截断。
  for (const seg of splitPluginTokens(text)) {
    if (seg.kind === "plugin") {
      html += pluginPillHTML(seg.token, seg.source, pluginNameResolver);
      continue;
    }
    // 第二层：文件引用（引号形式或含路径特征的 `#path`；纯 `#word` 留给旧版技能）。
    for (const fseg of splitFileMentionTokens(seg.value)) {
      if (fseg.kind === "file_mention") {
        html += filePillHTML(fseg.path, fseg.isDir);
        continue;
      }
      // 第三层：@专家 / 技能 token。
      html += tokenizeMentionSkill(fseg.value);
    }
  }
  return html;
}

/** 把 token 文本解析为 DOM 片段：先切分 #BrowserElement:{JSON}，其余按 @/# 解析。 */
function tokenizeToHTML(text: string, pluginNameResolver?: (token: string) => string | undefined): string {
  const segments = splitBrowserElementTokens(text);
  return segments
    .map((seg, i) =>
      seg.kind === "browser_element"
        ? browserPillHTML(seg.payload)
        : tokenizePlain(seg.value, pluginNameResolver, i === 0),
    )
    .join("");
}

/** 单个 DOM 节点的 token 贡献：文本按原文，pill（data-type）按其序列化 token，
 *  无 data-type 的容器（br、包裹 span 等）递归子节点。 */
function serializeNode(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) {
    return node.textContent ?? "";
  }
  if (node.nodeType !== Node.ELEMENT_NODE) return "";
  const e = node as HTMLElement;
  // 换行节点还原为 \n（escapeHtml 的 br 与 Shift+Enter 默认 insertLineBreak 同源），
  // 否则 value / 发送消息丢失换行（往返不闭合）。
  if (e.tagName === "BR") return "\n";
  const type = e.getAttribute("data-type");
  if (type === "mention") {
    const id = e.getAttribute("data-id") ?? "";
    const name = e.getAttribute("data-name") ?? "";
    return `@${name}(agent_id=${id})`;
  }
  if (type === "skill") {
    const name = e.getAttribute("data-name") ?? "";
    // 斜杠新协议 `/name`；旧版 hash pill（历史文本兼容）保持 `#name` 往返一致。
    return e.getAttribute("data-source") === "slash" ? `/${name}` : `#${name}`;
  }
  if (type === "plugin") {
    const token = e.getAttribute("data-token") ?? e.getAttribute("data-name") ?? "";
    return e.getAttribute("data-source") === "slash" ? `/Plugin:{${token}}` : `#Plugin:{${token}}`;
  }
  if (type === "file") {
    // 由 data-path 经 formatFileMention 还原完整 token（含空格路径加引号、目录尾随 `/`）。
    const path = e.getAttribute("data-path") ?? "";
    const isDir = e.getAttribute("data-is-dir") === "true";
    return formatFileMention(path, isDir) ?? `#${path}`;
  }
  if (type === "command") {
    const name = e.getAttribute("data-name") ?? "";
    return `/${name}`;
  }
  if (type === "browser_element") {
    // 还原 `#BrowserElement:{JSON}`，键序与 serializeBrowserElementToken 一致（往返稳定）。
    const payload: BrowserElementPayload = {
      tagName: e.getAttribute("data-tag-name") ?? "",
      selector: e.getAttribute("data-selector") ?? "",
      url: e.getAttribute("data-url") ?? "",
    };
    const xpath = e.getAttribute("data-xpath");
    if (xpath) payload.xpath = xpath;
    const text = e.getAttribute("data-text");
    if (text) payload.text = text;
    const outerHTML = e.getAttribute("data-outer-html");
    if (outerHTML) payload.outerHTML = outerHTML;
    const innerText = e.getAttribute("data-inner-text");
    if (innerText) payload.innerText = innerText;
    return serializeBrowserElementToken(payload);
  }
  let out = "";
  for (const child of Array.from(e.childNodes)) out += serializeNode(child);
  return out;
}

/** 把编辑器 DOM 序列化为 token 文本。 */
function serializeElement(el: HTMLElement): string {
  let out = "";
  for (const child of Array.from(el.childNodes)) out += serializeNode(child);
  return out;
}

/** 查找光标前最后一个 @ / # / 行首 / 的查询上下文（其后无空格才进入查询模式）。 */
function getQueryContext(el: HTMLElement, caret: number): { trigger: "@" | "#" | "/"; query: string; start: number; end: number } | null {
  const text = serializeElement(el);
  const before = text.slice(0, caret);
  // / 命令：仅当整段输入以 / 开头（行首）时触发。
  if (before.startsWith("/") && !before.includes(" ")) {
    return { trigger: "/", query: before.slice(1), start: 0, end: caret };
  }
  // 引号形式文件查询：`#"..."`（允许空格，可未闭合即时过滤）——优先于通用扫描，
  // 因空白边界扫描无法跨越路径中的空格。
  const quoted = before.match(/#"[^"]*"?$/);
  if (quoted) {
    const start = before.length - quoted[0].length;
    return { trigger: "#", query: quoted[0].slice(2).replace(/"$/, ""), start, end: caret };
  }
  // 找最后一个 @ 或 #；/ 仅在行首（命令区）触发。
  let idx = -1;
  let trigger: "@" | "#" | "/" | null = null;
  for (let i = before.length - 1; i >= 0; i--) {
    const ch = before[i];
    if (ch === "@") { idx = i; trigger = "@"; break; }
    if (ch === "#") { idx = i; trigger = "#"; break; }
    if (ch === " " || ch === "\n") break; // 遇到空白停止
  }
  if (idx === -1 || !trigger) return null;
  const query = before.slice(idx + 1);
  // @ 专家 query 含括号（正在输入 agent_id 元数据）则不触发；文件 query 允许括号。
  if (trigger === "@" && (query.includes(")") || query.includes("("))) return null;
  return { trigger, query, start: idx, end: caret };
}

/** 光标位置 → 序列化 token 文本偏移。pill 在 DOM 中只显示名（如「张伟」），序列化后是
 *  完整 token（如 `@张伟(agent_id=uuid)`），长度不等；直接用 DOM 文本长度会把光标错位到
 *  序列化文本中间，导致第一个 mention 之后无法再触发候选菜单（@ 多人失效的根因）。
 *  按 serializeElement 同序遍历：文本节点按字符计长，pill 按其序列化 token 计长。 */
function serializedCaret(el: HTMLElement): number {
  const sel = window.getSelection();
  if (!sel || sel.rangeCount === 0 || !el.contains(sel.anchorNode)) {
    return serializeElement(el).length;
  }
  const anchor = sel.anchorNode;
  const anchorOffset = sel.anchorOffset;
  let caret = 0;
  let found = false;
  const walk = (node: Node): void => {
    if (found) return;
    if (node === anchor) {
      found = true;
      if (node.nodeType === Node.TEXT_NODE) {
        caret += Math.min(anchorOffset, (node as Text).data.length);
      }
      // 元素锚点（pill 边界）：pill 原子，整体计入（视作落在 pill 之后）。
      return;
    }
    if (node.nodeType === Node.TEXT_NODE) {
      caret += (node as Text).data.length;
      return;
    }
    const e = node as HTMLElement;
    if (e.tagName === "BR") {
      // 换行节点与 serializeNode 同源：计 1（\n）。
      caret += 1;
      return;
    }
    if (e.getAttribute("data-type")) {
      // pill 元素：与其序列化 token 等长，不下钻（内部文本不参与偏移）。
      // 注意必须用 serializeNode（含节点自身 token），serializeElement 只遍历子节点。
      caret += serializeNode(e).length;
      return;
    }
    for (const child of Array.from(node.childNodes)) walk(child);
  };
  for (const child of Array.from(el.childNodes)) walk(child);
  if (!found) return serializeElement(el).length;
  return caret;
}

export function ContentEditableMentionInput({
  value,
  onChange,
  onQuery,
  placeholder,
  onKeyDown,
  insertMentionRef,
  pluginNameResolver,
  onPasteFiles,
}: ContentEditableMentionInputProps) {
  const editorRef = useRef<HTMLDivElement>(null);
  const isUpdating = useRef(false);
  // resolver 经 ref 取最新值：insertMentionRef 注册 effect 依赖为 []，
  // 直接闭包捕获会拿到首帧（插件列表未加载）的空映射，导致 pill 回退显示原始 token。
  const pluginNameResolverRef = useRef(pluginNameResolver);
  pluginNameResolverRef.current = pluginNameResolver;

  // 外部 value 变化时同步 DOM（仅当序列化结果不同，避免覆盖光标）。
  useEffect(() => {
    const el = editorRef.current;
    if (!el || isUpdating.current) return;
    const current = serializeElement(el);
    if (current !== value) {
      el.innerHTML = tokenizeToHTML(value, pluginNameResolverRef.current);
    }
     
  }, [value]);

  const commit = (el: HTMLElement) => {
    if (!el) return;
    isUpdating.current = true;
    const text = serializeElement(el);
    onChange(text);
    // 同步收尾并发射查询：emitQuery 只读 DOM 序列化与当前选区，不依赖 React 提交；
    // 不用 rAF 延迟——延迟回调与 React 离散事件同步 flush 存在时序竞争（实测插入
    // pill 后再次输入 @，rAF 版本候选菜单不再弹出，同步版稳定）。
    isUpdating.current = false;
    emitQuery(el);
  };

  const emitQuery = (el: HTMLElement) => {
    if (!onQuery) return;
    onQuery(getQueryContext(el, serializedCaret(el)));
  };

  const handleInput = () => {
    const el = editorRef.current;
    if (el) commit(el);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    const el = editorRef.current;
    if (!el) return;
    const sel = window.getSelection();
    const isInPill =
      sel && sel.rangeCount > 0 && sel.anchorNode?.nodeType === Node.ELEMENT_NODE
        ? (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "mention" ||
          (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "skill" ||
          (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "plugin" ||
          (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "command" ||
          (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "file" ||
          (sel.anchorNode as HTMLElement).getAttribute?.("data-type") === "browser_element"
        : false;

    // 原子删除：光标在 pill 内/相邻时一次删除整个 pill。
    if ((e.key === "Backspace" || e.key === "Delete") && isInPill) {
      e.preventDefault();
      const pill = sel?.anchorNode as HTMLElement;
      pill.remove();
      commit(el);
      return;
    }
    // 光标跳转：进入 pill 时跳到起点/终点。
    if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && isInPill) {
      e.preventDefault();
      const pill = sel?.anchorNode as HTMLElement;
      const range = document.createRange();
      if (e.key === "ArrowLeft") {
        range.setStartBefore(pill);
        range.collapse(true);
      } else {
        range.setStartAfter(pill);
        range.collapse(true);
      }
      sel?.removeAllRanges();
      sel?.addRange(range);
      return;
    }

    onKeyDown?.(e);
    if (e.key === "Enter" && !e.shiftKey) {
      // 交由上层处理发送（preventDefault 由上层 onKeyDown 完成）
      return;
    }
    emitQuery(el);
  };

  // 插入 mention（供候选菜单调用）。
  useEffect(() => {
    if (insertMentionRef) {
      insertMentionRef.current = (node, range) => {
        const el = editorRef.current;
        if (!el) return;
        const text = serializeElement(el);
        let insertAt = text.length;
        let prefix = "";
        const suffix = " ";
        if (range) {
          insertAt = range.end;
          prefix = text.slice(0, range.start);
        } else {
          // 在光标处插入
          const sel = window.getSelection();
          if (sel && sel.rangeCount > 0 && el.contains(sel.anchorNode)) {
            const anchor = sel.anchorNode as Node;
            const r = sel.getRangeAt(0).cloneRange();
            r.selectNodeContents(el);
            r.setEnd(anchor, sel.anchorOffset);
            insertAt = r.toString().length;
          }
          prefix = text.slice(0, insertAt);
        }
        const after = text.slice(insertAt);
        // text：纯文本插入（语音听写转写结果），在光标处原样拼接，不做 token 渲染。
        if (node.type === "text") {
          const inserted = node.plainText ?? "";
          const sep = prefix && !/\s$/.test(prefix) && !/^\s/.test(inserted) ? " " : "";
          const next = `${prefix}${sep}${inserted}${after}`;
          el.innerHTML = tokenizeToHTML(next, pluginNameResolverRef.current);
          onChange(next);
          // 光标移到插入文本之后（同 command 分支的双重 rAF：等 React 提交 + effect 重建完成）；
          // 携带 caretOffset 时落在指定偏移（快捷指令模板的 `{+}` 占位处）。
          const insertEnd =
            node.caretOffset === undefined
              ? (prefix + sep + inserted).length
              : prefix.length + sep.length + node.caretOffset;
          const placeCaretAt = () => {
            // 依序列化偏移定位光标：从前向后遍历文本节点累计长度；
            // 换行以 <br> 表示（escapeHtml），与 serializeNode 同源计 1。
            const sel = window.getSelection();
            if (!sel) return;
            const walker = document.createTreeWalker(
              el,
              NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT,
              {
                acceptNode: (n) =>
                  n.nodeType === Node.TEXT_NODE ||
                  (n.nodeType === Node.ELEMENT_NODE && (n as HTMLElement).tagName === "BR")
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT,
              },
            );
            let remaining = insertEnd;
            let target: Text | null = null;
            let targetOffset = 0;
            while (walker.nextNode()) {
              const node = walker.currentNode;
              if (node.nodeType === Node.ELEMENT_NODE) {
                remaining -= 1; // <br> → \n
                continue;
              }
              const textNode = node as Text;
              const len = textNode.data.length;
              if (remaining <= len) {
                target = textNode;
                targetOffset = remaining;
                break;
              }
              remaining -= len;
            }
            if (target) {
              const range = document.createRange();
              range.setStart(target, targetOffset);
              range.collapse(true);
              sel.removeAllRanges();
              sel.addRange(range);
            }
          };
          placeCaretAt();
          requestAnimationFrame(() => requestAnimationFrame(placeCaretAt));
          onQuery?.(null);
          return;
        }
        // browser_element：拾取元素以 `#BrowserElement:{JSON}` token 追加到输入末尾，
        // 渲染为 pill block（固定追加到末尾，避免光标偏移映射到序列化文本的误差）。
        if (node.type === "browser_element") {
          const token = serializeBrowserElementToken({
            tagName: node.tagName ?? "",
            selector: node.selector ?? "",
            url: node.url ?? "",
            xpath: node.xpath,
            text: node.text,
            outerHTML: node.outerHTML,
            innerText: node.innerText,
          });
          const sep = text && !/\s$/.test(text) ? " " : "";
          const next = `${text}${sep}${token} `;
          el.innerHTML = tokenizeToHTML(next, pluginNameResolverRef.current);
          onChange(next);
          // 光标移到末尾（同 command 分支的双重 rAF，见下）。
          const placeCaretAtEnd = () => {
            const rangeSel = document.createRange();
            rangeSel.selectNodeContents(el);
            rangeSel.collapse(false);
            const s = window.getSelection();
            s?.removeAllRanges();
            s?.addRange(rangeSel);
          };
          placeCaretAtEnd();
          requestAnimationFrame(() => requestAnimationFrame(placeCaretAtEnd));
          onQuery?.(null);
          return;
        }
        // command：插入命令 token（`/goal`），渲染为 command pill，由 chatStore 拦截执行。
        if (node.type === "command") {
          const cmd = `${node.name}${suffix}${after}`;
          el.innerHTML = tokenizeToHTML(`${prefix}${cmd}`, pluginNameResolverRef.current);
          onChange(`${prefix}${cmd}`);
          // 光标移到末尾：onChange 触发父组件重渲染 → useEffect 重建 DOM 会重置光标，
          // 因此用双重 rAF 在 React 提交 + effect 重建完成后再次定位到末尾，避免后续
          // 输入文字被插入到开头。
          const placeCaretAtEnd = () => {
            const rangeSel = document.createRange();
            rangeSel.selectNodeContents(el);
            rangeSel.collapse(false);
            const s = window.getSelection();
            s?.removeAllRanges();
            s?.addRange(rangeSel);
          };
          placeCaretAtEnd();
          requestAnimationFrame(() => requestAnimationFrame(placeCaretAtEnd));
          onQuery?.(null);
          return;
        }
        const token =
          node.type === "mention"
            ? `@${node.name}(agent_id=${node.id})`
            : node.type === "plugin"
              ? `/Plugin:{${node.pluginToken ?? node.id}}`
              : node.type === "file"
                ? (formatFileMention(node.filePath ?? node.id, node.isDir ?? false) ??
                  `#${node.filePath ?? node.id}`)
                : `/${node.name}`; // skill → 斜杠协议（tokenizer 渲染为 skill pill）
        const next = `${prefix}${token}${suffix}${after}`;
        el.innerHTML = tokenizeToHTML(next, pluginNameResolverRef.current);
        onChange(next);
        // 光标移到插入 token 之后
        const rangeSel = document.createRange();
        rangeSel.selectNodeContents(el);
        rangeSel.collapse(false);
        const s = window.getSelection();
        s?.removeAllRanges();
        s?.addRange(rangeSel);
        onQuery?.(null);
      };
    }
    return () => {
      if (insertMentionRef) insertMentionRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 粘贴拦截：剪贴板文件（截图 / 复制的图片）优先交由上层上传为附件；
  // 纯文本粘贴则把 token 重新解析为 pill。
  const handlePaste = (e: React.ClipboardEvent) => {
    e.preventDefault();
    const el = editorRef.current;
    if (!el) return;
    const files = Array.from(e.clipboardData.files);
    if (files.length > 0) {
      onPasteFiles?.(files);
      return;
    }
    const text = e.clipboardData
      .getData("text/plain")
      // Windows 剪贴板 CRLF 归一。
      .replace(/\r\n/g, "\n")
      // 连续空行折叠为单个空行（网页/Excel 复制常见大量空行，避免输入框被撑爆）。
      .replace(/\n{3,}/g, "\n\n");
    const html = tokenizeToHTML(text, pluginNameResolver);
    const sel = window.getSelection();
    if (sel && sel.rangeCount > 0) {
      const range = sel.getRangeAt(0);
      const frag = range.createContextualFragment(html);
      range.deleteContents();
      range.insertNode(frag);
      range.collapse(false);
      sel.removeAllRanges();
      sel.addRange(range);
    }
    commit(el);
  };

  return (
    <div
      ref={editorRef}
      contentEditable
      role="textbox"
      aria-multiline="true"
      data-placeholder={placeholder}
      className="input-textarea custom-scrollbar mention-editor"
      onInput={handleInput}
      onKeyDown={handleKeyDown}
      onPaste={handlePaste}
      onBlur={() => onQuery?.(null)}
    />
  );
}
