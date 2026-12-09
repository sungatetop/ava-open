// 生成的文件列表：Agent 生成的产物，列表形式展示，点击在 Canvas 打开。
import { Package } from "lucide-react";
import { SessionArtifact } from "../../../utils/artifactExtractor";
import { useSessionArtifactStore } from "../../../store/sessionArtifactStore";
import { typeIcons, typeAccent } from "../artifactVisual";
import { Tooltip } from "../../common/Tooltip";

export function GeneratedSection({ artifacts }: { artifacts: SessionArtifact[] }) {
  const openArtifact = useSessionArtifactStore((s) => s.openArtifact);

  if (artifacts.length === 0) {
    return (
      <div className="flex h-full min-h-[120px] flex-col items-center justify-center gap-2 text-center">
        <Package size={22} className="text-[var(--color-text-quaternary)]" />
        <p className="text-12 text-[var(--color-text-tertiary)]">暂无生成文件</p>
      </div>
    );
  }

  return (
    <div className="space-y-0.5 p-2">
      {artifacts.map((a) => (
        <Tooltip key={a.id} content={a.path} variant="multiline" side="top" wrapperClassName="block w-full">
          <button
            type="button"
            onClick={() => openArtifact(a)}
            className="group flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <span
              className={`grid h-6 w-6 shrink-0 place-items-center rounded-md ${
                typeAccent[a.type] || typeAccent.file
              }`}
            >
              {typeIcons[a.type] || typeIcons.file}
            </span>
            <span className="min-w-0 flex-1 truncate text-13 font-medium text-[var(--color-text-secondary)] group-hover:text-[var(--color-text-primary)]">
              {a.name}
            </span>
            <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">
              {a.remote ? "远程" : "本地文件"}
            </span>
          </button>
        </Tooltip>
      ))}
    </div>
  );
}
