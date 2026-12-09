/**
 * 节点输入输出端点定义
 *
 * 定义每种节点类型的输入输出参数，用于画布连接验证和类型检查。
 */
import type { CreativeNodeType } from "./creativeCanvas";

export interface NodePort {
  id: string;
  label: string;
  type: "text" | "image" | "video" | "audio" | "file" | "any";
  required?: boolean;
}

export interface NodePortsDefinition {
  inputs: NodePort[];
  outputs: NodePort[];
}

export const NODE_PORTS: Record<CreativeNodeType, NodePortsDefinition> = {
  // === 输入节点 ===
  text_input: { inputs: [], outputs: [{ id: "text", label: "文本", type: "text" }] },
  image_input: { inputs: [], outputs: [{ id: "image", label: "图片", type: "image" }] },
  audio_input: { inputs: [], outputs: [{ id: "audio", label: "音频", type: "audio" }] },
  video_input: { inputs: [], outputs: [{ id: "video", label: "视频", type: "video" }] },

  // === 图像生成节点 ===
  text_to_image: {
    inputs: [{ id: "prompt", label: "提示词", type: "text", required: true }],
    outputs: [{ id: "image", label: "生成图片", type: "image" }],
  },
  text_image_to_image: {
    inputs: [
      { id: "image", label: "输入图片", type: "image", required: true },
      { id: "prompt", label: "提示词", type: "text", required: true },
    ],
    outputs: [{ id: "image", label: "生成图片", type: "image" }],
  },
  image_edit: {
    inputs: [
      { id: "image", label: "输入图片", type: "image", required: true },
      { id: "instruction", label: "编辑指令", type: "text", required: true },
    ],
    outputs: [{ id: "image", label: "编辑后图片", type: "image" }],
  },

  // === 视频生成节点 ===
  text_to_video: {
    inputs: [{ id: "prompt", label: "提示词", type: "text", required: true }],
    outputs: [{ id: "video", label: "生成视频", type: "video" }],
  },
  image_to_video: {
    inputs: [{ id: "image", label: "输入图片", type: "image", required: true }],
    outputs: [{ id: "video", label: "生成视频", type: "video" }],
  },
  reference_to_video: {
    inputs: [{ id: "image", label: "参考图", type: "image", required: true }],
    outputs: [{ id: "video", label: "生成视频", type: "video" }],
  },
  video_edit: {
    inputs: [
      { id: "video", label: "输入视频", type: "video", required: true },
      { id: "instruction", label: "编辑指令", type: "text", required: true },
    ],
    outputs: [{ id: "video", label: "编辑后视频", type: "video" }],
  },

  // === 音频节点 ===
  text_to_speech: {
    inputs: [{ id: "text", label: "文本", type: "text", required: true }],
    outputs: [{ id: "audio", label: "语音", type: "audio" }],
  },
  speech_to_text: {
    inputs: [{ id: "audio", label: "音频", type: "audio", required: true }],
    outputs: [{ id: "text", label: "文本", type: "text" }],
  },

  // === 处理节点 ===
  text_process: {
    inputs: [{ id: "text", label: "文本", type: "text", required: true }],
    outputs: [{ id: "text", label: "处理结果", type: "text" }],
  },

  // === 输出/预览节点 ===
  file_output: {
    inputs: [{ id: "content", label: "内容", type: "any", required: true }],
    outputs: [],
  },
  image_preview: {
    inputs: [{ id: "image", label: "图片", type: "image", required: false }],
    outputs: [{ id: "image", label: "图片", type: "image" }],
  },
  video_preview: {
    inputs: [{ id: "video", label: "视频", type: "video", required: false }],
    outputs: [{ id: "video", label: "视频", type: "video" }],
  },
  audio_preview: {
    inputs: [{ id: "audio", label: "音频", type: "audio", required: false }],
    outputs: [{ id: "audio", label: "音频", type: "audio" }],
  },
};

export function getNodeInputPorts(nodeType: CreativeNodeType): NodePort[] {
  return NODE_PORTS[nodeType].inputs;
}

export function getNodeOutputPorts(nodeType: CreativeNodeType): NodePort[] {
  return NODE_PORTS[nodeType].outputs;
}

export function isPortTypeCompatible(outputType: string, inputType: string): boolean {
  if (inputType === "any") return true;
  return outputType === inputType;
}
