// 编排节点类型注册表：类型 → 图标 / 默认标签 / 分类分组（节点面板渐进式披露）。
// 端口元数据由后端 node-metadata 端点权威提供（orchestrationStore.nodeMetadata）。

import {
  AlertTriangle,
  AudioLines,
  Bot,
  Clapperboard,
  ClipboardEdit,
  Combine,
  CornerDownRight,
  Database,
  Ear,
  File as FileIcon,
  FileText,
  Film,
  GitBranch,
  Globe,
  Image as ImageIcon,
  ImagePlus,
  Images,
  Merge,
  Mic,
  Music,
  Play,
  PlusSquare,
  RefreshCcw,
  Repeat,
  Route,
  Scissors,
  Sparkles,
  Square,
  TextCursorInput,
  Type,
  Video,
  Wand2,
  Workflow,
  type LucideIcon,
} from "lucide-react";
import type { NodeType } from "../../../types/orchestration";

export interface NodeRegistryEntry {
  icon: LucideIcon;
  label: string;
  /** 图标主色（Tailwind text-* 类）：工具条/插入菜单统一取用，仅着色图标不加底色。 */
  color: string;
}

export const NODE_REGISTRY: Record<NodeType, NodeRegistryEntry> = {
  // 流程
  start: { icon: Play, label: "开始", color: "text-[var(--tone-green)]" },
  end: { icon: Square, label: "结束", color: "text-[var(--tone-rose)]" },
  human_input: { icon: ClipboardEdit, label: "人工输入", color: "text-[var(--tone-sky)]" },
  // 执行
  llm: { icon: Sparkles, label: "LLM", color: "text-[var(--tone-violet)]" },
  agent: { icon: Bot, label: "智能体", color: "text-[var(--tone-blue)]" },
  // 逻辑
  router: { icon: GitBranch, label: "条件分支", color: "text-[var(--tone-amber)]" },
  semantic_router: { icon: Route, label: "语义路由", color: "text-[var(--tone-orange)]" },
  iteration: { icon: Repeat, label: "迭代", color: "text-[var(--tone-cyan)]" },
  loop: { icon: RefreshCcw, label: "循环审核", color: "text-[var(--tone-teal)]" },
  join: { icon: Combine, label: "汇聚", color: "text-[var(--tone-indigo)]" },
  aggregator: { icon: Merge, label: "变量聚合", color: "text-[var(--tone-fuchsia)]" },
  // 数据
  knowledge_base: { icon: Database, label: "知识库", color: "text-[var(--tone-amber)]" },
  text_input: { icon: FileText, label: "文本预览", color: "text-[var(--tone-lime)]" },
  text_assign: { icon: Type, label: "文本赋值", color: "text-[var(--tone-green)]" },
  image: { icon: ImageIcon, label: "图片", color: "text-[var(--tone-pink)]" },
  file: { icon: FileIcon, label: "文件", color: "text-[var(--tone-orange)]" },
  assign: { icon: PlusSquare, label: "赋值", color: "text-[var(--tone-green)]" },
  // 扩展
  http: { icon: Globe, label: "HTTP 请求", color: "text-[var(--tone-sky)]" },
  error: { icon: AlertTriangle, label: "错误触发", color: "text-[var(--tone-red)]" },
  iteration_start: { icon: CornerDownRight, label: "迭代开始", color: "text-[var(--tone-cyan)]" },
  // 创作生成家族（对齐创作画布任务类型；执行设施复用 CreativeManager）。
  // 图像 → 暖粉系 / 视频 → 紫蓝系 / 音频 → 青蓝系 / 文本 → 绿系
  text_to_image: { icon: ImagePlus, label: "文生图", color: "text-[var(--tone-pink)]" },
  text_image_to_image: { icon: Images, label: "图生图", color: "text-[var(--tone-fuchsia)]" },
  image_edit: { icon: Wand2, label: "图像编辑", color: "text-[var(--tone-purple)]" },
  text_to_video: { icon: Video, label: "文生视频", color: "text-[var(--tone-indigo)]" },
  text_image_to_video: { icon: Clapperboard, label: "图生视频", color: "text-[var(--tone-blue)]" },
  reference_to_video: { icon: Film, label: "参考生视频", color: "text-[var(--tone-cyan)]" },
  video_edit: { icon: Scissors, label: "视频编辑", color: "text-[var(--tone-rose)]" },
  voice_clone: { icon: AudioLines, label: "语音克隆", color: "text-[var(--tone-cyan)]" },
  text_to_speech: { icon: Mic, label: "语音合成", color: "text-[var(--tone-sky)]" },
  music_generation: { icon: Music, label: "音乐生成", color: "text-[var(--tone-violet)]" },
  speech_to_text: { icon: Ear, label: "语音识别", color: "text-[var(--tone-teal)]" },
  text_process: { icon: TextCursorInput, label: "文本处理", color: "text-[var(--tone-green)]" },
  comfy_workflow: { icon: Workflow, label: "ComfyUI 工作流", color: "text-[var(--tone-orange)]" },
};

/** 创作生成家族节点类型集合（与 CreativeTaskType 同名，serde snake_case 一致；
 *  内嵌表单据此分流到 CreativeInlineConfig）。 */
export const CREATIVE_NODE_TYPES: ReadonlySet<NodeType> = new Set<NodeType>([
  "text_to_image",
  "text_image_to_image",
  "image_edit",
  "text_to_video",
  "text_image_to_video",
  "reference_to_video",
  "video_edit",
  "voice_clone",
  "text_to_speech",
  "music_generation",
  "speech_to_text",
  "text_process",
]);

/** 节点面板分组（画布左侧工具条）：模型/工具等参数配置内嵌目标节点属性面板（对齐 Dify）。
 *  iteration_start 不入面板——迭代容器创建时自动生成，仅存在于容器子图内。 */
export interface NodePaletteGroup {
  title: string;
  types: NodeType[];
  /** 创作家族分组：工具条渲染时归入「创作」独立列。 */
  creative?: boolean;
}

export const NODE_PALETTE_GROUPS: NodePaletteGroup[] = [
  { title: "流程", types: ["start", "end", "human_input"] },
  { title: "执行", types: ["llm", "agent"] },
  { title: "逻辑", types: ["router", "semantic_router", "iteration", "loop", "join", "aggregator"] },
  { title: "数据", types: ["knowledge_base", "text_input", "text_assign", "file", "image"] },
  { title: "图像生成", types: ["text_to_image", "text_image_to_image", "image_edit"], creative: true },
  { title: "视频生成", types: ["text_to_video", "text_image_to_video", "reference_to_video", "video_edit"], creative: true },
  { title: "音频", types: ["voice_clone", "text_to_speech", "music_generation", "speech_to_text"], creative: true },
  { title: "文本", types: ["text_process"], creative: true },
  { title: "扩展", types: ["http", "error", "comfy_workflow"] },
];

/** 工具条两列拆分：主列（流程/执行/逻辑/数据/扩展）与创作列（图像/视频/音频/文本）。
 *  NODE_PALETTE_GROUPS 仍为完整联合，供边上插入菜单等全量场景使用。 */
export const NODE_PALETTE_MAIN_GROUPS = NODE_PALETTE_GROUPS.filter((g) => !g.creative);
export const NODE_PALETTE_CREATIVE_GROUPS = NODE_PALETTE_GROUPS.filter((g) => g.creative);
