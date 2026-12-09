import React from "react";
import { NodeProps } from "reactflow";
import { NodeFrame, FieldLabel } from "./NodeFrame";
import { useCreativeStore } from "../../../store/creativeStore";
import { NodeData } from "../../../types/creativeCanvas";

export const FileOutputNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="file_output" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <FieldLabel>输出路径</FieldLabel>
      <input
        value={data.outputPath || "/outputs/"}
        onChange={(e) => useCreativeStore.getState().updateNode(id, { data: { ...data, outputPath: e.target.value } })}
        className="w-full px-2.5 py-1.5 text-xs field-xs text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
        placeholder="/outputs/"
      />
      {data.result && (
        <p className="text-11 text-[var(--color-accent)] truncate">{data.result}</p>
      )}
    </NodeFrame>
  );
});
FileOutputNode.displayName = "FileOutputNode";

function PreviewBody({ type, result }: { type: "image" | "video" | "audio"; result?: string }) {
  if (!result) {
    return <div className="py-4 text-center text-11 text-[var(--color-text-tertiary)]">连接上游节点以预览</div>;
  }
  if (type === "image") {
    return <img src={result} alt="preview" className="max-h-40 w-full rounded object-contain bg-[var(--color-bg-canvas)]" />;
  }
  if (type === "video") {
    return <video src={result} controls className="max-h-40 w-full rounded bg-[var(--color-bg-canvas)]" />;
  }
  return <audio src={result} controls className="w-full" />;
}

export const ImagePreviewNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="image_preview" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <PreviewBody type="image" result={data.result} />
    </NodeFrame>
  );
});
ImagePreviewNode.displayName = "ImagePreviewNode";

export const VideoPreviewNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="video_preview" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <PreviewBody type="video" result={data.result} />
    </NodeFrame>
  );
});
VideoPreviewNode.displayName = "VideoPreviewNode";

export const AudioPreviewNode = React.memo(({ data, selected, id }: NodeProps<NodeData>) => {
  const removeNode = useCreativeStore((s) => s.removeNode);
  return (
    <NodeFrame nodeType="audio_preview" selected={selected} status={data.status} onDelete={() => removeNode(id)}>
      <PreviewBody type="audio" result={data.result} />
    </NodeFrame>
  );
});
AudioPreviewNode.displayName = "AudioPreviewNode";
