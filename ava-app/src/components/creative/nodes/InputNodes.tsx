import React, { useState } from "react";
import { NodeProps } from "reactflow";
import { NodeFrame, FieldLabel } from "./NodeFrame";
import { useCreativeStore } from "../../../store/creativeStore";
import { NodeData } from "../../../types/creativeCanvas";

export const TextInputNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  const [val, setVal] = useState(data.content || "");
  return (
    <NodeFrame nodeType="text_input" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <FieldLabel>文本内容</FieldLabel>
      <textarea
        value={val}
        onChange={(e) => {
          setVal(e.target.value);
          updateNode(id, { data: { ...data, content: e.target.value } });
        }}
        rows={3}
        className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)] resize-none"
        placeholder="输入文本..."
      />
    </NodeFrame>
  );
});
TextInputNode.displayName = "TextInputNode";

export const ImageInputNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="image_input" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <FieldLabel>图片路径 / URL / data URL</FieldLabel>
      <input
        value={data.filePath || ""}
        onChange={(e) => updateNode(id, { data: { ...data, filePath: e.target.value } })}
        className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
        placeholder="输入图片路径..."
      />
      {data.filePath && (
        <img
          src={data.filePath}
          alt="input"
          className="mt-1 max-h-24 w-full rounded object-contain bg-[var(--color-bg-canvas)]"
        />
      )}
    </NodeFrame>
  );
});
ImageInputNode.displayName = "ImageInputNode";

export const AudioInputNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="audio_input" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <FieldLabel>音频路径 / URL</FieldLabel>
      <input
        value={data.filePath || ""}
        onChange={(e) => updateNode(id, { data: { ...data, filePath: e.target.value } })}
        className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
        placeholder="输入音频路径..."
      />
    </NodeFrame>
  );
});
AudioInputNode.displayName = "AudioInputNode";

export const VideoInputNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const updateNode = useCreativeStore((s) => s.updateNode);
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="video_input" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <FieldLabel>视频路径 / URL</FieldLabel>
      <input
        value={data.filePath || ""}
        onChange={(e) => updateNode(id, { data: { ...data, filePath: e.target.value } })}
        className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
        placeholder="输入视频路径..."
      />
    </NodeFrame>
  );
});
VideoInputNode.displayName = "VideoInputNode";
