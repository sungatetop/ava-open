import { useRef, useEffect, useLayoutEffect, useState, useMemo, useCallback } from "react";
import { Send, Square, Mic, AudioLines, Loader2, Plus, ChevronDown, ChevronLeft, ChevronRight, Box, Cpu, FolderOpen, Gauge, Check } from "lucide-react";
import { open } from "@tauri-apps/plugin-dialog";
import type { ReasoningEffort } from "../../api/models";
import type { ModelRecordDTO } from "../../types/models";
import { useModelCatalogStore } from "../../store/modelCatalogStore";
import { sttApi } from "../../api/stt";
import { useVoiceInput } from "../../hooks/useVoiceInput";
import { useRealtimeVoice } from "../../hooks/useRealtimeVoice";
import type { SttSettings } from "../../types/stt";
import { workspacesApi, Workspace } from "../../api/workspaces";
import { filesApi } from "../../api/files";
import { useChatStore } from "../../store/chatStore";
import { useToastStore } from "../../store/toastStore";
import { useBrowserElementStore } from "../../store/browserElementStore";
import type { Attachment } from "../../types/chat";
import type { ContextUsage } from "../../types/engine";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";
import { getAssetUrl } from "../../utils/asset";
import { parseModelId } from "../../utils/modelId";
import { ModelPickerPanel } from "../settings/model/ModelPicker";
import type { MentionData } from "../../utils/mentionConstants";
import { extractMentions } from "../../utils/mentionConstants";
import type { PluginInfo } from "../../types/plugin";
import { ContentEditableMentionInput, type MentionNode } from "./input/ContentEditableMentionInput";
import { MentionOverlay } from "./input/MentionOverlay";
import { PermissionModeMenu } from "./input/PermissionModeMenu";
import { PlanChip } from "./input/PlanChip";
import { AgentSwitcher } from "./AgentSwitcher";
import { FileChip } from "../common/FileChip";
import { useMention } from "../../hooks/useMention";
import { useQuickCommandStore } from "../../store/quickCommandStore";
import { expandQuickCommandTemplate } from "../../utils/quickCommandTemplate";
import type { SuggestionItem } from "./input/SuggestionMenu";
import { getProviderLogo } from "../../utils/provider";

/** 上下文余量告警缓冲（对齐 claude-code：used > window − 20_000 变警告色）。 */
const CONTEXT_WARNING_BUFFER_TOKENS = 20_000;

/**
 * 思考强度档位选项（对齐 dsh ModelSelect effort pane）。
 * "default" = 跟随模型管理配置（请求不带 reasoning_effort，回退模型 caps）；
 * off/low/medium/high/xhigh/max 为会话级显式覆盖档位，英文标签与后端枚举值一致。
 * 模型声明了 reasoning_efforts 时仅展示声明档位（见 effectiveEffortChoices）。
 */
const EFFORT_CHOICES: Array<{ value: "default" | ReasoningEffort; label: string; hint: string }> = [
  { value: "default", label: "跟随默认", hint: "使用模型管理中的配置" },
  { value: "off", label: "off", hint: "关闭思考，直接回答" },
  { value: "low", label: "low", hint: "轻量思考，低延迟" },
  { value: "medium", label: "medium", hint: "中等思考" },
  { value: "high", label: "high", hint: "深度思考，复杂任务" },
  { value: "xhigh", label: "xhigh", hint: "极深思考" },
  { value: "max", label: "max", hint: "最强推理，最高消耗" },
];

interface MessageInputProps {
  input: string;
  setInput: (value: string) => void;
  onSend: (mentions?: MentionData[]) => void;
  onStop: () => void;
  isLoading: boolean;
  selectedModel: string;
  onModelChange: (model: string) => void;
  selectedWorkspace?: Workspace | null;
  onWorkspaceChange?: (ws: Workspace | null) => void;
  /** 已选附件（用于预览与随消息发送） */
  attachments?: Attachment[];
  onAttachmentsChange?: (attachments: Attachment[]) => void;
  /** 上下文占用快照覆盖（Canvas 内嵌聊天等本地 runtime 场景传入；缺省读全局 chatStore）。 */
  contextUsage?: ContextUsage | null;
  /** 压缩进行中覆盖（缺省读全局 chatStore）。 */
  compacting?: boolean;
  /** 手动压缩回调覆盖（缺省用全局 chatStore.compactSession）。 */
  onCompact?: () => void;
}

export function MessageInput({
  input,
  setInput,
  onSend,
  onStop,
  isLoading,
  selectedModel,
  onModelChange,
  selectedWorkspace,
  onWorkspaceChange,
  attachments,
  onAttachmentsChange,
  contextUsage: contextUsageProp,
  compacting: compactingProp,
  onCompact,
}: MessageInputProps) {
  // 窄容器适配：按 omnibox 实际宽度逐级隐藏工具栏文字标签（最终仅保留图标），避免文字挤压换行溢出。
  // 用 ResizeObserver 而非 CSS 容器查询：容器查询的 layout containment 会把下拉的 fixed 遮罩
  // 限定在 omnibox 内，破坏"点击外部关闭"行为。
  const omniboxRef = useRef<HTMLDivElement | null>(null);
  const [compact, setCompact] = useState(0); // 0=完整；1=模型名缩为「模型」（V6）；2=再隐藏智能体/工作空间名；3=仅图标
  useLayoutEffect(() => {
    const el = omniboxRef.current;
    if (!el) return;
    const measure = () => {
      const w = el.clientWidth;
      setCompact(w <= 420 ? 3 : w <= 540 ? 2 : w <= 660 ? 1 : 0);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // 选择附件：web 与 Tauri 统一经 /v1/uploads 落盘，返回服务端路径随消息发送；
  // 预览用本地 objectURL（会话内有效，重载后走 transcript 中的 data URL）。
  // Tauri 文档类（非图片）不读取/转发文件内容，仅告知服务端本地路径，
  // 由服务端复制进上传缓存目录（避免大文档经 webview 二进制转发）。
  /** 待上传附件：web/图片携带内容 Blob；Tauri 文档类仅携带本地路径（服务端复制）。 */
  type PickedFile = { name: string; mime: string } & ({ blob: Blob } | { srcPath: string });

  const handlePickAttachments = async () => {
    try {
      const isTauri = typeof window !== "undefined" && window.__TAURI_INTERNALS__ !== undefined;
      const files: PickedFile[] = [];
      if (isTauri) {
        const selected = await open({
          multiple: true,
          title: "选择附件",
          filters: [
            { name: "图片", extensions: ["png", "jpg", "jpeg", "gif", "webp", "svg"] },
            { name: "视频", extensions: ["mp4", "webm", "ogv"] },
            { name: "音频", extensions: ["mp3", "wav", "oga", "flac", "aac"] },
            { name: "所有文件", extensions: ["*"] },
          ],
        });
        if (!selected) return;
        const paths = Array.isArray(selected) ? selected : [selected];
        for (const p of paths) {
          const name = p.split(/[\\/]/).pop() || p;
          if (/\.(png|jpe?g|gif|webp|svg|bmp|ico)$/i.test(name)) {
            // 图片：读回内容走二进制上传（内联多模态与预览需要）。
            const res = await fetch(getAssetUrl(p));
            if (!res.ok) throw new Error(`读取文件失败: ${p}`);
            const blob = await res.blob();
            files.push({ blob, name, mime: blob.type || mimeFromName(p) });
          } else {
            // 文档类：只传本地路径，服务端自行复制存储。
            files.push({ srcPath: p, name, mime: mimeFromName(p) });
          }
        }
      } else {
        const picked = await new Promise<File[]>((resolve) => {
          const input = document.createElement("input");
          input.type = "file";
          input.multiple = true;
          input.onchange = () => resolve(Array.from(input.files ?? []));
          input.click();
        });
        for (const f of picked) {
          files.push({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) });
        }
      }
      await uploadAsAttachments(files);
    } catch (err) {
      console.error("[input] 选择附件失败:", err);
    }
  };

  // 统一上传：文件经 /v1/uploads 落盘为附件（附件选择器与图片粘贴共用）。
  const uploadAsAttachments = async (files: PickedFile[]) => {
    const items: Attachment[] = [];
    for (const f of files) {
      const resp =
        "srcPath" in f
          ? await filesApi.uploadFromPath(f.srcPath, f.name, f.mime)
          : await filesApi.upload(f.blob, f.name, f.mime);
      items.push({
        id: `att-${Date.now()}-${items.length}`,
        name: resp.name,
        path: resp.path,
        type: resp.mime_type,
        url: "blob" in f ? URL.createObjectURL(f.blob) : "",
        size: resp.size,
      });
    }
    onAttachmentsChange?.([...(attachments || []), ...items]);
  };

  // 粘贴图片上传：截图 / 复制的图片直接 Ctrl+V 即附加（编辑器检出剪贴板文件后回调）。
  const handlePasteFiles = (files: File[]) => {
    void uploadAsAttachments(files.map((f) => ({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) })))
      .catch((err) => console.error("[input] 粘贴图片上传失败:", err));
  };

  // 拖入文件上传：文件拖到输入框即附加（与选择/粘贴共用上传链路）。
  // 仅对携带文件的拖拽生效（types 含 "Files"），不干扰内部节点拖拽（如 FlowCanvas）。
  const [dragOver, setDragOver] = useState(false);
  const handleDragOver = (e: React.DragEvent) => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    setDragOver(true);
  };
  const handleDragLeave = (e: React.DragEvent) => {
    // dragleave 在移入/移出子元素时也会触发，仅在真正离开 omnibox 时复位高亮。
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    setDragOver(false);
  };
  const handleDrop = (e: React.DragEvent) => {
    e.preventDefault();
    setDragOver(false);
    const files = Array.from(e.dataTransfer.files);
    if (files.length === 0) return;
    void uploadAsAttachments(files.map((f) => ({ blob: f, name: f.name, mime: f.type || mimeFromName(f.name) })))
      .catch((err) => console.error("[input] 拖入文件上传失败:", err));
  };

  const removeAttachment = (id: string) => {
    onAttachmentsChange?.((attachments || []).filter((a) => a.id !== id));
  };

  // mention 候选：广场专家智能体 + 技能。
  const [agentItems, setAgentItems] = useState<SuggestionItem[]>([]);
  const [skillItems, setSkillItems] = useState<SuggestionItem[]>([]);
  const insertMentionRef = useRef<((node: MentionNode, range?: { start: number; end: number }) => void) | null>(null);

  // 语音听写（STT）：设置总开关决定麦克风入口显隐；转写文本经 insertMentionRef
  // 插入输入框光标处（不自动发送）。录音中 Esc 取消；再次点击结束并转写。
  const [sttSettings, setSttSettings] = useState<SttSettings | null>(null);
  const { addToast } = useToastStore();
  useEffect(() => {
    let cancelled = false;
    sttApi
      .getSettings()
      .then((s) => {
        if (!cancelled) setSttSettings(s);
      })
      .catch(() => {
        if (!cancelled) setSttSettings(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const sttEnabled = sttSettings?.enabled === true;
  const sttConfigReady =
    sttEnabled &&
    (sttSettings!.mode === "provider"
      ? sttSettings!.provider.model.trim() !== ""
      : sttSettings!.local.model_id.trim() !== "");
  const {
    status: voiceStatus,
    elapsedSec: voiceElapsedSec,
    error: voiceError,
    clearError,
    start: startVoice,
    stopAndTranscribe,
    cancel: cancelVoice,
  } = useVoiceInput((text) => {
    insertMentionRef.current?.({ type: "text", id: "stt-dictation", name: "语音输入", plainText: text });
  });
  useEffect(() => {
    if (!voiceError) return;
    addToast("error", "语音输入失败", voiceError);
    clearError();
  }, [voiceError, addToast, clearError]);
  // 录音中 Esc 取消。
  useEffect(() => {
    if (voiceStatus !== "recording") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") cancelVoice();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [voiceStatus, cancelVoice]);

  // 实时对话链路：capability 选「实时对话」且实时会话开启时，麦克风入口走流式识别
  // （partial 草稿气泡实时预览，句终稿经 insertMentionRef 插入光标处，不自动发送）。
  const realtimeActive =
    sttEnabled && sttSettings!.capability === "realtime" && sttSettings!.realtime.enabled;
  const rtConfigReady = sttEnabled && sttSettings!.realtime.model.trim() !== "";
  const {
    status: rtStatus,
    partial: rtPartial,
    error: rtError,
    clearError: rtClearError,
    start: rtStart,
    stop: rtStop,
    cancel: rtCancel,
  } = useRealtimeVoice((text) => {
    if (text) insertMentionRef.current?.({ type: "text", id: "stt-realtime", name: "实时语音", plainText: text });
  });
  useEffect(() => {
    if (!rtError) return;
    addToast("error", "实时语音失败", rtError);
    rtClearError();
  }, [rtError, addToast, rtClearError]);
  // 实时会话中 Esc 取消（连接中 / 识别中 / 收尾中均可）。
  useEffect(() => {
    if (rtStatus !== "connecting" && rtStatus !== "live" && rtStatus !== "finishing") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") rtCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [rtStatus, rtCancel]);

  // 内置浏览器拾取元素：事件中枢暂存到 store，这里逐个以 `#BrowserElement:{JSON}` token
  // 插入输入区渲染为 pill block，插入完成后清空暂存。
  const pendingElements = useBrowserElementStore((s) => s.pendingElements);
  const clearPendingElements = useBrowserElementStore((s) => s.clearAll);
  useEffect(() => {
    if (pendingElements.length === 0) return;
    for (const el of pendingElements) {
      insertMentionRef.current?.({
        type: "browser_element",
        id: el.id,
        name: el.tagName || "el",
        tagName: el.tagName,
        selector: el.selector,
        url: el.url,
        text: el.text,
        xpath: el.xpath,
        outerHTML: el.outerHTML,
        innerText: el.innerText,
      });
    }
    clearPendingElements();
  }, [pendingElements, clearPendingElements]);

  // 切换器的展开状态（智能体切换器状态内聚在 AgentSwitcher 组件中）
  const [modelOpen, setModelOpen] = useState(false);
  // 模型下拉 pane（对齐 dsh ModelSelect 两级菜单）：model=模型列表；effort=推理等级 radio。
  const [modelPane, setModelPane] = useState<"model" | "effort">("model");
  const [workspaceOpen, setWorkspaceOpen] = useState(false);

  // 思考强度档位（全局 chatStore，localStorage 持久化；"default" = 跟随模型 caps）。
  const reasoningEffort = useChatStore((s) => s.reasoningEffort);
  const setReasoningEffort = useChatStore((s) => s.setReasoningEffort);

  // 对话类模型数据（按供应商分组，只展示 kind === chat）
  // 模型目录订阅（catalog store 单源；挂载时惰性 ensure 一次 GET /v1/models）。
  const catalogModels = useModelCatalogStore((s) => s.models);
  const catalogDefaultModel = useModelCatalogStore((s) => s.defaultModel);
  const ensureCatalog = useModelCatalogStore((s) => s.ensured);
  useEffect(() => {
    void ensureCatalog();
  }, [ensureCatalog]);

  // 对话类过滤口径（与设置页默认模型一致；P0-d 起列表渲染统一走 ModelPickerPanel）。
  const chatFilter = useMemo(() => (m: ModelRecordDTO) => m.kind === "chat", []);

  // 工作空间列表统一从 store 读取，保证与侧边栏数据源一致。

  const workspaces = useChatStore((s) => s.workspaces);
  const refreshSessions = useChatStore((s) => s.refreshSessions);
  // 上下文占用快照（turn_end 下发）与手动压缩态（对齐 claude-code ctx 状态栏 / /compact）。
  // prop 覆盖优先（Canvas 内嵌聊天用本地 runtime），未传时回退全局 chatStore。
  const storeContextUsage = useChatStore((s) => s.contextUsage);
  const storeCompacting = useChatStore((s) => s.compacting);
  const storeCompactSession = useChatStore((s) => s.compactSession);
  const contextUsage = contextUsageProp !== undefined ? contextUsageProp : storeContextUsage;
  const compacting = compactingProp !== undefined ? compactingProp : storeCompacting;
  const handleCompact = onCompact ?? storeCompactSession;

  // 加载 mention 候选：广场专家智能体 + 技能 + 插件。
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const [agentsRes, skillsRes, pluginsRes] = await Promise.all([
          import("../../api/agents").then((m) => m.agentsApi.list()),
          import("../../api/skills").then((m) => m.skillsApi.list()),
          import("../../api/plugins").then((m) => m.pluginsApi.list()),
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
    { id: "/goal", name: "/goal", subtitle: "设定/管理长期目标（edit/pause/resume/clear/budget）", type: "command" },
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

  // 当前工作区（文件候选搜索的工作区根，与文件树数据源一致）。
  const currentWorkspace = workspaces.find((w) => w.id === selectedWorkspace?.id) ?? selectedWorkspace ?? null;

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

  // 新建工作空间
  const [createError, setCreateError] = useState<string | null>(null);

  // 展开下拉时回到模型 pane；关闭时复位（搜索词在 ModelPickerPanel 内部，随面板卸载自清）。
  useEffect(() => {
    if (!modelOpen) setModelPane("model");
  }, [modelOpen]);

  /**
   * 当前选中模型记录（供触发器展示 + effort pane 档位声明解析）。
   * 统一 `provider:model`（冒号）格式，兼容两种存量值：完整 id 与裸模型名；
   * 解析经 parseModelId（首个冒号切分），不再做子串模糊匹配。
   */
  const currentRecord = useMemo<ModelRecordDTO | null>(() => {
    if (!selectedModel) return null;
    const exact = catalogModels.find((m) => m.id === selectedModel);
    if (exact) return exact;
    const parsed = parseModelId(selectedModel);
    if (parsed) {
      return catalogModels.find((m) => m.providerName === parsed.provider && m.modelId === parsed.modelId) ?? null;
    }
    return catalogModels.find((m) => m.modelId === selectedModel) ?? null;
  }, [selectedModel, catalogModels]);

  /**
   * 触发器展示记录：优先当前会话选择；会话空选择 = 跟随全局默认（P1-h），会话
   * 选择在目录中失配（stale id / 供应商已删）时同样回退全局默认展示（UX 报告
   * 缺陷⑦：按钮退化为裸「选择模型」而设置页显示模型名，行为不一致）。实际发送
   * 仍按选择值走后端解析，展示回退不影响发送语义。
   */
  const displayRecord = useMemo<ModelRecordDTO | null>(() => {
    if (currentRecord) return currentRecord;
    if (!catalogDefaultModel) return null;
    return (
      catalogModels.find((m) => m.id === catalogDefaultModel) ??
      catalogModels.find((m) => m.modelId === catalogDefaultModel) ??
      null
    );
  }, [currentRecord, catalogDefaultModel, catalogModels]);

  /**
   * 当前模型的推理档位声明（caps.reasoning_efforts）。存在时 effort pane 仅展示
   * 声明档位（+ default/off）；存量档位未被声明覆盖时自愈回退 default。
   */
  const declaredEfforts = useMemo<ReasoningEffort[] | null>(() => {
    const map = currentRecord?.capabilities?.reasoning_efforts;
    return map ? (Object.keys(map) as ReasoningEffort[]) : null;
  }, [currentRecord]);

  const effectiveEffortChoices = useMemo(() => {
    if (!declaredEfforts) return EFFORT_CHOICES;
    return EFFORT_CHOICES.filter(
      (c) =>
        c.value === "default" ||
        c.value === "off" ||
        declaredEfforts.includes(c.value as ReasoningEffort),
    );
  }, [declaredEfforts]);

  // 存量档位自愈：声明存在而当前档位未被覆盖时回退 default（避免显式发送非法档位）。
  useEffect(() => {
    if (
      declaredEfforts &&
      reasoningEffort !== "default" &&
      reasoningEffort !== "off" &&
      !declaredEfforts.includes(reasoningEffort)
    ) {
      setReasoningEffort("default");
    }
  }, [declaredEfforts, reasoningEffort, setReasoningEffort]);

  // 加载工作空间列表（列表由 store 提供，此处无需本地加载）

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // 先处理 mention 菜单键盘交互（↑↓/Enter/Tab/Esc）。
    if (mention.handleKeyDown(e)) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      // 回合进行中允许 Enter 插话（steer，chatStore 按纯文本入队）；压缩中禁止。
      if (input.trim() && !compacting) {
        onSend(extractMentions(input));
      }
    }
  };

  const handleCreateWorkspace = async () => {
    setCreateError(null);
    // 浏览器模式无 Tauri 壳，plugin-dialog 的 open 依赖 invoke 会裸抛
    // `Cannot read properties of undefined (reading 'invoke')`（UX 报告缺陷⑤）：
    // 提前拦截，给出用户可读指引而非技术异常。
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      setCreateError("目录选择器仅在桌面客户端可用；浏览器端请使用桌面客户端创建工作空间");
      return;
    }
    let selected: string | string[] | null;
    try {
      selected = await open({
        directory: true,
        multiple: false,
        title: "选择工作空间目录",
      });
    } catch (err) {
      setCreateError(err instanceof Error ? err.message : "无法打开目录选择器");
      return;
    }
    const path = Array.isArray(selected) ? selected[0] : selected;
    if (!path) return; // 用户取消

    try {
      const created = await workspacesApi.create(path);
      // 新建后刷新 store 中的工作空间列表，保证侧边栏同步。
      await refreshSessions();
      onWorkspaceChange?.(created);
      setWorkspaceOpen(false);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "创建失败";
      setCreateError(msg);
    }
  };

  // 三态发送按钮：
  // busy + 有输入 → steer 发送（warning 色）；busy + 无输入 → 停止；空闲 + 有输入 → 发送；全空 → 禁用。
  const canSend = input.trim().length > 0 && !isLoading;

  return (
    <div className="px-5 lg:px-8 pb-4 pt-2">
      <div className="max-w-[800px] mx-auto">
        <div
          ref={omniboxRef}
          onDragOver={handleDragOver}
          onDragLeave={handleDragLeave}
          onDrop={handleDrop}
          className={`omnibox${compact ? ` omnibox-compact-${compact}` : ""}${dragOver ? " omnibox-drag" : ""}`}
        >
          {/* 待发送附件行（对齐参考稿）：胶囊 chip 置于 omnibox 内部顶部，正文在其下输入。 */}
          {attachments && attachments.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 px-3 pt-2.5">
              {attachments.map((a) => (
                <FileChip key={a.id} attachment={a} onRemove={() => removeAttachment(a.id)} />
              ))}
            </div>
          )}
          <div className="input-main-row">
            <div className="relative flex-1">
              <ContentEditableMentionInput
                value={input}
                onChange={setInput}
                onQuery={mention.handleQueryChange}
                onKeyDown={handleKeyDown}
                insertMentionRef={insertMentionRef}
                pluginNameResolver={pluginNameResolver}
                onPasteFiles={handlePasteFiles}
                placeholder="输入消息 @ 提及智能体 / # 提及技能或插件，Enter 发送，Shift+Enter 换行"
              />
            </div>
          </div>

          {/* mention 候选浮层锚定 .omnibox（position: relative）本身：
              bottom-full 对齐输入框外沿，避免锚到内层文本区而被 padding 顶入框内；
              mb-3(12px) 恰好越过 pt-2 + GoalBar mb-1 的间隙，不遮挡上方 GoalBar。 */}
          {mention.query && (
            <MentionOverlay
              trigger={mention.query.trigger}
              items={mention.items}
              selectedIndex={mention.selectedIndex}
              onSelect={mention.select}
              onHover={mention.setSelectedIndex}
            />
          )}

          {/* 实时识别草稿气泡：partial 增量实时预览（不污染输入框），句终稿经回调插入光标处。
              pointer-events-none 保证不挡输入区点击；锚定 omnibox 上沿，与 mention 浮层同层。 */}
          {realtimeActive && rtStatus === "live" && rtPartial && (
            <div className="pointer-events-none absolute bottom-[calc(100%+8px)] left-0 right-0 z-[var(--z-dropdown)] rounded-md bg-[var(--color-bg-panel)] px-3.5 py-2.5 shadow-[var(--shadow-xl)] theme-transition">
              <div className="flex items-start gap-2">
                <AudioLines size={13} className="mt-0.5 shrink-0 animate-pulse text-[var(--color-error)]" />
                <span className="line-clamp-3 text-xs leading-relaxed text-[var(--color-text-secondary)]">{rtPartial}</span>
              </div>
            </div>
          )}

          <div className="input-bottom-toolbar">
            <div className="input-toolbar">
              {/* 附件上传入口（对齐参考稿的 + 按钮）：选择 / 粘贴 / 拖入统一经 /v1/uploads 落盘为附件。 */}
              <Tooltip content="添加附件" side="top">
                <button className="input-tool-btn" aria-label="添加附件" onClick={() => void handlePickAttachments()}>
                  <Plus size={16} />
                </button>
              </Tooltip>

              {/* 计划模式激活态 chip（plan 时出现，点击退出） */}
              <PlanChip />

              {/* 审批权限模式切换器 */}
              <PermissionModeMenu />

              {/* Agent 切换器（会话主线程身份绑定） */}
              <AgentSwitcher />

              {/* 模型选择器 */}
              <div className="relative">
                <Tooltip content="选择模型" side="top">
                  <button
                    onClick={() => setModelOpen((v) => !v)}
                    aria-label="选择模型"
                    className={`input-tool-btn ${modelOpen ? "input-tool-btn-active" : ""}`}
                  >
                    {(() => {
                      const logo = displayRecord ? getProviderLogo(displayRecord.providerName) : null;
                      return logo ? (
                        <img src={logo} alt="" className="h-3.5 w-3.5 rounded object-contain" />
                      ) : (
                        <Cpu size={14} />
                      );
                    })()}
                    <span className="input-tool-btn-label input-tool-btn-label-model">
                      {/* UX 报告 V6：compact-1 档隐藏完整模型名后按钮只剩供应商 logo
                          （如 volcengine 蓝色三角）语义不可辨——改显示固定短词「模型」
                          保持可读；compact-2 起整体隐藏（见 index.css 分档规则）。 */}
                      {compact >= 1
                        ? "模型"
                        : displayRecord
                          ? `${displayRecord.source === "builtin" ? "" : `${displayRecord.providerName}:`}${displayRecord.displayName}${reasoningEffort !== "default" ? ` · ${reasoningEffort}` : ""}`
                          : "选择模型"}
                    </span>
                    <ChevronDown size={12} />
                  </button>
                </Tooltip>
                {modelOpen && (
                  <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setModelOpen(false)} />
                )}
                <PopoverPanel
                  open={modelOpen}
                  dir="up"
                  className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-80 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] custom-scrollbar theme-transition"
                >
                  {modelPane === "model" && (
                    <ModelPickerPanel
                      value={selectedModel}
                      filter={chatFilter}
                      emptyHint="暂无对话模型，请到设置 → 模型引擎查看"
                      onEscape={() => setModelOpen(false)}
                      onSelect={(id) => {
                        // 把唯一 id 回写到父组件（会话级持久化，P1-h：选择即 PUT
                        // /model-selection）；全局默认模型改由设置页维护，不再联动写入。
                        onModelChange(id);
                        setModelOpen(false);
                      }}
                      header={
                        /* 推理等级入口（对齐 dsh ModelSelect 根菜单第二行：label + 当前值 + 右箭头） */
                        <button
                          onClick={() => setModelPane("effort")}
                          className="mx-1.5 mb-1 flex w-[calc(100%-0.75rem)] items-center gap-2 rounded-sm px-2 py-1.5 text-left text-12 transition-colors hover:bg-[var(--color-bg-hover)]"
                        >
                          <Gauge size={13} className="text-[var(--color-text-tertiary)]" />
                          <span className="font-medium text-[var(--color-text-secondary)]">推理等级</span>
                          <span className="ml-auto text-11 font-medium text-[var(--color-text-tertiary)]">
                            {reasoningEffort === "default" ? "跟随默认" : reasoningEffort}
                          </span>
                          <ChevronRight size={12} className="text-[var(--color-text-tertiary)]" />
                        </button>
                      }
                    />
                  )}
                  {modelPane === "effort" && (
                    <div>
                      {/* 面包屑返回行（对齐 dsh 钻入层级：Esc 返回模型的菜单等价物） */}
                      <button
                        onClick={() => setModelPane("model")}
                        className="mx-1.5 mb-1 flex w-[calc(100%-0.75rem)] items-center gap-1.5 rounded-sm px-2 py-1.5 text-left text-11 font-medium text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                      >
                        <ChevronLeft size={12} />
                        返回模型列表
                      </button>
                      <div className="px-3 pb-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
                        推理等级
                      </div>
                      {/* 档位 radio（对齐 dsh effort pane；声明存在时仅展示声明档位） */}
                      {effectiveEffortChoices.map((choice) => {
                        const selected = reasoningEffort === choice.value;
                        return (
                          <button
                            key={choice.value}
                            onClick={() => {
                              setReasoningEffort(choice.value);
                              setModelOpen(false);
                            }}
                            className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors ${
                              selected
                                ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                                : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                            }`}
                          >
                            <span className="font-semibold">{choice.label}</span>
                            {choice.hint && (
                              <span className="truncate text-11 text-[var(--color-text-tertiary)]">{choice.hint}</span>
                            )}
                            {selected && <Check size={13} className="ml-auto shrink-0" />}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </PopoverPanel>
              </div>

              {/* 工作空间切换器 */}
              {onWorkspaceChange && (
                <div className="relative">
                  <Tooltip content="切换工作空间" side="top">
                    <button
                      onClick={() => setWorkspaceOpen((v) => !v)}
                      aria-label="切换工作空间"
                      className={`input-tool-btn ${workspaceOpen ? "input-tool-btn-active" : ""}`}
                    >
                      <Box size={14} />
                      <span className="input-tool-btn-label input-tool-btn-label-ws">
                        {currentWorkspace?.name || "选择工作空间"}
                      </span>
                      <ChevronDown size={12} />
                    </button>
                  </Tooltip>
                  {workspaceOpen && (
                    <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setWorkspaceOpen(false)} />
                  )}
                  <PopoverPanel
                    open={workspaceOpen}
                    dir="up"
                    className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-64 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition"
                  >
                        <button
                          onClick={() => void handleCreateWorkspace()}
                          className="flex w-full items-center gap-2 border-b border-[var(--color-border-default)] px-3 py-2 text-left text-sm text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
                        >
                          <FolderOpen size={14} />
                          打开新目录
                        </button>
                        {createError && (
                          <div className="border-b border-[var(--color-border-default)] px-3 py-2 text-xs text-[var(--color-error)]">
                            {createError}
                          </div>
                        )}
                        {workspaces.length === 0 && (
                          <div className="px-3 py-2 text-sm text-[var(--color-text-tertiary)]">暂无工作空间</div>
                        )}
                        <div className="max-h-56 overflow-y-auto custom-scrollbar">
                          {workspaces.map((w) => (
                            <button
                              key={w.id}
                              onClick={() => {
                                onWorkspaceChange(w);
                                setWorkspaceOpen(false);
                              }}
                              className={`flex w-full items-center gap-2 px-3 py-2 text-left text-sm transition-colors ${
                                w.id === currentWorkspace?.id
                                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                                  : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                              }`}
                            >
                              <span className="truncate">{w.name}</span>
                            </button>
                          ))}
                        </div>
                  </PopoverPanel>
                </div>
              )}

              {/* 上下文占用 + 手动压缩（合并显示，对齐 claude-code /compact）：
                  仪表盘展示占用（余量 < 20K tokens 变警示色，cc 语义），点击把历史折叠成摘要，释放窗口空间。 */}
              <Tooltip
                content={
                  compacting
                    ? "正在压缩上下文…"
                    : contextUsage
                      ? `上下文占用：${contextUsage.used_tokens.toLocaleString()} / ${contextUsage.max_tokens.toLocaleString()} tokens（${contextUsage.used_percent}%），点击压缩（把历史折叠成摘要）`
                      : "暂无上下文占用信息，发送消息后可压缩"
                }
                variant="multiline"
                side="top"
              >
                <button
                  onClick={() => void handleCompact()}
                  disabled={compacting || isLoading || !contextUsage}
                  aria-label="压缩上下文"
                  className={`input-tool-btn ${
                    compacting
                      ? "input-tool-btn-active"
                      : contextUsage &&
                          contextUsage.used_tokens >
                            contextUsage.max_tokens - CONTEXT_WARNING_BUFFER_TOKENS
                        ? "text-[var(--color-warning)]"
                        : "text-[var(--color-text-tertiary)]"
                  }`}
                >
                  <Gauge size={14} className={compacting ? "animate-spin" : ""} />
                  {contextUsage && (
                    <span className="input-tool-btn-label font-mono">{contextUsage.used_percent}%</span>
                  )}
                  <span className="input-tool-btn-label">{compacting ? "压缩中" : "压缩"}</span>
                </button>
              </Tooltip>
            </div>
            {/* 语音入口：按能力档位分派——实时对话（流式识别，Esc 取消）或听写（点击结束并转写）。
                会话进行中再次点击结束；连接/转写/收尾中禁点；未配置完成时 toast 引导去设置页。 */}
            {sttEnabled && (
              <Tooltip
                content={
                  realtimeActive
                    ? rtStatus === "live"
                      ? "实时识别中 — 点击结束，Esc 取消"
                      : rtStatus === "connecting"
                        ? "连接中…"
                        : rtStatus === "finishing"
                          ? "收尾中…"
                          : "实时语音输入"
                    : voiceStatus === "recording"
                      ? `录音中 ${voiceElapsedSec}s — 点击结束并转写，Esc 取消`
                      : voiceStatus === "transcribing"
                        ? "转写中…"
                        : "语音输入"
                }
                variant="multiline"
                side="top"
              >
                <button
                  onClick={() => {
                    if (realtimeActive) {
                      if (rtStatus === "live") {
                        rtStop();
                        return;
                      }
                      if (rtStatus === "connecting" || rtStatus === "finishing") return;
                      // 听写会话进行中不允许并发开实时麦。
                      if (voiceStatus === "recording" || voiceStatus === "transcribing") return;
                      if (!rtConfigReady) {
                        addToast("warning", "实时会话未配置", "请先到 设置 → 语音输入 开启实时会话并填写实时模型名");
                        return;
                      }
                      void rtStart();
                      return;
                    }
                    // 实时会话进行中不允许切回听写。
                    if (rtStatus === "connecting" || rtStatus === "live" || rtStatus === "finishing") return;
                    if (voiceStatus === "recording") {
                      void stopAndTranscribe();
                      return;
                    }
                    if (voiceStatus === "transcribing") return;
                    if (!sttConfigReady) {
                      addToast("warning", "语音输入未配置", "请先到 设置 → 语音输入 完成识别方式与模型配置");
                      return;
                    }
                    void startVoice();
                  }}
                  aria-label="语音输入"
                  className={`input-action-btn ${
                    (realtimeActive ? rtStatus === "live" || rtStatus === "connecting" : voiceStatus === "recording")
                      ? "input-action-btn-active"
                      : ""
                  }`}
                >
                  {realtimeActive ? (
                    rtStatus === "connecting" || rtStatus === "finishing" ? (
                      <Loader2 size={16} className="animate-spin" />
                    ) : (
                      <AudioLines
                        size={16}
                        className={rtStatus === "live" ? "animate-pulse text-[var(--color-error)]" : ""}
                      />
                    )
                  ) : voiceStatus === "transcribing" ? (
                    <Loader2 size={16} className="animate-spin" />
                  ) : (
                    <Mic
                      size={16}
                      className={voiceStatus === "recording" ? "animate-pulse text-[var(--color-error)]" : ""}
                    />
                  )}
                </button>
              </Tooltip>
            )}
            {/* 发送/停止：busy + 有输入 = 排队发送（会话结束后自动发出，warning 色 Send）；busy + 无输入 = 停止（Square）；
                空闲 + 有输入 = 发送；空闲 + 无输入 = 禁用。 */}
            <Tooltip
              content={
                (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
                  ? "排队发送（会话结束后自动发送）"
                  : isLoading || compacting
                    ? "停止"
                    : "发送"
              }
              side="top"
            >
              <button
                onClick={() => {
                  const hasInput = input.trim().length > 0 || (attachments?.length ?? 0) > 0;
                  if (isLoading || compacting) {
                    if (hasInput) onSend(extractMentions(input));
                    else onStop();
                  } else if (canSend) onSend(extractMentions(input));
                }}
                disabled={!isLoading && !compacting && !canSend}
                aria-label={
                  (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
                    ? "排队发送"
                    : isLoading || compacting
                      ? "停止"
                      : "发送"
                }
                className={`input-send-btn ${
                  (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
                    ? "input-send-btn-steer"
                    : isLoading || compacting
                      ? "input-send-btn-generating"
                      : canSend
                        ? "input-send-btn-ready"
                        : ""
                }`}
              >
                {(isLoading || compacting) && !((attachments?.length ?? 0) > 0 || input.trim().length > 0) ? (
                  <Square size={16} />
                ) : (
                  <Send size={16} />
                )}
              </button>
            </Tooltip>
          </div>
        </div>
      </div>
    </div>
  );
}

/** 依据文件扩展名推断 MIME 类型（用于附件类别判定与预览）。 */
function mimeFromName(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  const map: Record<string, string> = {
    png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
    webp: "image/webp", svg: "image/svg+xml", bmp: "image/bmp",
    mp4: "video/mp4", webm: "video/webm", ogv: "video/ogg",
    mp3: "audio/mpeg", wav: "audio/wav", oga: "audio/ogg", flac: "audio/flac", aac: "audio/aac",
    pdf: "application/pdf", txt: "text/plain", md: "text/markdown",
    json: "application/json", csv: "text/csv",
  };
  return map[ext] || "application/octet-stream";
}
