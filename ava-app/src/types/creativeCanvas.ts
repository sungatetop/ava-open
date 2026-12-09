/**
 * 创作画布类型定义
 *
 * 定义创作画布的核心数据结构：画布配置、节点、连接、执行状态，
 * 以及节点库分类与节点类型元数据。采用节点式工作流画布设计。
 */

// === 画布配置 ===

export interface CreativeCanvasConfig {
  id: string;
  name: string;
  description?: string;
  output_path: string;
  nodes: CreativeNode[];
  edges: CreativeEdge[];
  created_at: string;
  updated_at: string;
  version: number;
}

// === 节点定义 ===

export type CreativeNodeType =
  | "text_input" // 文本输入
  | "image_input" // 图片输入
  | "audio_input" // 音频输入
  | "video_input" // 视频输入
  | "text_to_image" // 文生图
  | "text_image_to_image" // 图生图（需提示词）
  | "image_edit" // 图片编辑
  | "text_to_video" // 文生视频
  | "image_to_video" // 图生视频
  | "reference_to_video" // 参考图生视频
  | "video_edit" // 视频编辑
  | "text_to_speech" // 语音合成
  | "speech_to_text" // 语音识别
  | "text_process" // 文本处理
  | "file_output" // 文件输出
  | "image_preview" // 图片预览
  | "video_preview" // 视频预览
  | "audio_preview"; // 音频预览

export interface CreativeNode {
  id: string;
  type: CreativeNodeType;
  position: { x: number; y: number };
  data: NodeData;
  status: NodeStatus;
  progress?: number;
  result?: string; // 执行结果（文件路径 / URL）
}

export interface NodeData {
  title: string;
  label?: string;
  nodeType?: CreativeNodeType;
  content?: string; // 文本输入内容 / 提示词
  filePath?: string; // 输入文件路径
  outputPath?: string;
  isOutput?: boolean;
  config: Record<string, any>;
  inputs?: Record<string, any>;
  outputs?: Record<string, any>;
  result?: string;
  status?: NodeStatus;
  progress?: number;
}

export type NodeStatus = "idle" | "running" | "completed" | "error";

// === 连接定义 ===

export interface CreativeEdge {
  id: string;
  source: string; // 源节点 ID
  target: string; // 目标节点 ID
  sourceHandle?: string;
  targetHandle?: string;
}

// === 执行状态 ===

export interface CanvasExecutionState {
  isRunning: boolean;
  currentNodeId: string | null;
  completedNodes: string[];
  failedNodes: string[];
  startTime: string | null;
  endTime: string | null;
  error?: string;
}

// === 节点库分类 ===

export interface NodeCategory {
  id: string;
  label: string;
  icon: string;
  nodeTypes: CreativeNodeType[];
}

export const NODE_CATEGORIES: NodeCategory[] = [
  {
    id: "input",
    label: "输入",
    icon: "Type",
    nodeTypes: ["text_input", "image_input", "audio_input", "video_input"],
  },
  {
    id: "image",
    label: "图像生成",
    icon: "Image",
    nodeTypes: ["text_to_image", "text_image_to_image", "image_edit"],
  },
  {
    id: "video",
    label: "视频生成",
    icon: "Video",
    nodeTypes: [
      "text_to_video",
      "image_to_video",
      "reference_to_video",
      "video_edit",
    ],
  },
  {
    id: "audio",
    label: "音频",
    icon: "AudioLines",
    nodeTypes: ["text_to_speech", "speech_to_text"],
  },
  {
    id: "process",
    label: "处理",
    icon: "FileText",
    nodeTypes: ["text_process"],
  },
  {
    id: "output",
    label: "输出",
    icon: "FileOutput",
    nodeTypes: ["file_output"],
  },
  {
    id: "preview",
    label: "预览",
    icon: "Eye",
    nodeTypes: ["image_preview", "video_preview", "audio_preview"],
  },
];

// === 节点类型元数据 ===

export interface NodeTypeMetadata {
  type: CreativeNodeType;
  label: string;
  icon: string;
  color: string; // CSS 变量名
  description: string;
}

export const NODE_TYPE_METADATA: Record<CreativeNodeType, NodeTypeMetadata> = {
  text_input: { type: "text_input", label: "文本输入", icon: "Type", color: "var(--color-accent)", description: "输入文本提示词" },
  image_input: { type: "image_input", label: "图片输入", icon: "Image", color: "var(--orch-purple)", description: "上传/输入图片路径" },
  audio_input: { type: "audio_input", label: "音频输入", icon: "AudioLines", color: "var(--orch-purple)", description: "输入音频路径" },
  video_input: { type: "video_input", label: "视频输入", icon: "Video", color: "var(--orch-purple)", description: "输入视频路径" },
  text_to_image: { type: "text_to_image", label: "文生图", icon: "Wand2", color: "var(--orch-purple)", description: "根据文本生成图片" },
  text_image_to_image: { type: "text_image_to_image", label: "图生图", icon: "Layers", color: "var(--orch-purple)", description: "基于输入图片和提示词生成新图片" },
  image_edit: { type: "image_edit", label: "图片编辑", icon: "Pencil", color: "var(--orch-green)", description: "编辑和修饰图片" },
  text_to_video: { type: "text_to_video", label: "文生视频", icon: "Video", color: "var(--orch-blue)", description: "根据文本生成视频" },
  image_to_video: { type: "image_to_video", label: "图生视频", icon: "Film", color: "var(--orch-blue)", description: "基于图片生成视频" },
  reference_to_video: { type: "reference_to_video", label: "参考图生视频", icon: "Film", color: "var(--orch-blue)", description: "参考图生成视频" },
  video_edit: { type: "video_edit", label: "视频编辑", icon: "Scissors", color: "var(--orch-blue)", description: "编辑视频" },
  text_to_speech: { type: "text_to_speech", label: "语音合成", icon: "AudioLines", color: "var(--orch-cyan)", description: "文本转语音" },
  speech_to_text: { type: "speech_to_text", label: "语音识别", icon: "Mic", color: "var(--orch-cyan)", description: "语音转文本" },
  text_process: { type: "text_process", label: "文本处理", icon: "FileText", color: "var(--orch-cyan)", description: "对文本进行摘要/翻译/重写等操作" },
  file_output: { type: "file_output", label: "文件输出", icon: "FileOutput", color: "var(--orch-orange)", description: "保存产物到文件" },
  image_preview: { type: "image_preview", label: "图片预览", icon: "Eye", color: "var(--orch-purple)", description: "预览图片" },
  video_preview: { type: "video_preview", label: "视频预览", icon: "Eye", color: "var(--orch-blue)", description: "预览视频" },
  audio_preview: { type: "audio_preview", label: "音频预览", icon: "Headphones", color: "var(--orch-cyan)", description: "预览音频" },
};
