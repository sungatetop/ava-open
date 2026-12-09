import React from "react";
import { NodeProps } from "reactflow";
import { NodeFrame, FieldLabel, ProviderModelSelect, SelectField } from "./NodeFrame";
import { useCreativeStore } from "../../../store/creativeStore";
import { NodeData, CreativeNodeType } from "../../../types/creativeCanvas";
import { IMAGE_SIZES, VIDEO_SIZES } from "../../../constants/nodeConfigs";

interface GenNodeProps extends NodeProps<NodeData> {
  nodeType: CreativeNodeType;
  kind: "image" | "video" | "audio";
  promptLabel?: string;
}

export function GenerationNode({ data, selected, id, nodeType, kind, promptLabel = "提示词" }: GenNodeProps) {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  const config = data.config || {};
  const setConfig = (patch: Record<string, any>) =>
    updateNode(id, { data: { ...data, config: { ...config, ...patch } } });

  const sizes = kind === "image" ? IMAGE_SIZES : kind === "video" ? VIDEO_SIZES : [];

  return (
    <NodeFrame nodeType={nodeType} selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <div>
        <FieldLabel>{promptLabel}</FieldLabel>
        <textarea
          value={config.prompt || ""}
          onChange={(e) => setConfig({ prompt: e.target.value })}
          rows={3}
          className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)] resize-none"
          placeholder="描述生成内容..."
        />
      </div>

      <ProviderModelSelect
        nodeType={nodeType}
        providerId={config.provider || ""}
        model={config.model || ""}
        onProviderChange={(p) => setConfig({ provider: p, model: "" })}
        onModelChange={(m) => setConfig({ model: m })}
      />

      {sizes.length > 0 && (
        <div>
          <FieldLabel>尺寸</FieldLabel>
          <SelectField
            value={config.size || sizes[0].id}
            options={sizes.map((s) => ({ value: s.id, label: s.label }))}
            onChange={(v) => setConfig({ size: v })}
          />
        </div>
      )}

      {kind === "video" && (
        <div>
          <FieldLabel>时长（秒）</FieldLabel>
          <input
            type="number"
            min={1}
            max={60}
            value={config.duration || 5}
            onChange={(e) => setConfig({ duration: Number(e.target.value) })}
            className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
          />
        </div>
      )}
    </NodeFrame>
  );
}

// 图像生成节点
export const TextToImageNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="text_to_image" kind="image" />
));
TextToImageNode.displayName = "TextToImageNode";

export const TextImageToImageNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="text_image_to_image" kind="image" promptLabel="提示词（图生图）" />
));
TextImageToImageNode.displayName = "TextImageToImageNode";

export const ImageEditNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="image_edit" kind="image" promptLabel="编辑指令" />
));
ImageEditNode.displayName = "ImageEditNode";

// 视频生成节点
export const TextToVideoNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="text_to_video" kind="video" />
));
TextToVideoNode.displayName = "TextToVideoNode";

export const ImageToVideoNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="image_to_video" kind="video" />
));
ImageToVideoNode.displayName = "ImageToVideoNode";

export const ReferenceToVideoNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="reference_to_video" kind="video" />
));
ReferenceToVideoNode.displayName = "ReferenceToVideoNode";

export const VideoEditNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="video_edit" kind="video" promptLabel="编辑指令" />
));
VideoEditNode.displayName = "VideoEditNode";

// 音频节点
export const TextToSpeechNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="text_to_speech" kind="audio" promptLabel="要合成的文本" />
));
TextToSpeechNode.displayName = "TextToSpeechNode";

export const SpeechToTextNode = React.memo((props: NodeProps<NodeData>) => (
  <GenerationNode {...props} nodeType="speech_to_text" kind="audio" promptLabel="语言提示（可选）" />
));
SpeechToTextNode.displayName = "SpeechToTextNode";
