import { useEffect } from "react";
import { Palette } from "lucide-react";
import { CreativeCanvasEditor } from "./CreativeCanvasEditor";
import { useCreativeStore } from "../../store/creativeStore";
import { useModelCatalogStore } from "../../store/modelCatalogStore";

export function CreativeCanvasView() {
  const { currentCanvas, savedCanvases, setCurrentCanvas, addSavedCanvas, createEmptyCanvas, providers, fetchSavedCanvases } =
    useCreativeStore();
  const ensureCatalog = useModelCatalogStore((s) => s.ensured);

  useEffect(() => {
    // 惰性确保模型目录已加载：catalog refresh 成功后会把 providers 派生进创作侧视图
    // （creativeStore.setEngineProviders 由 store 统一驱动，不再双源自拉竞态）。
    void ensureCatalog();
    fetchSavedCanvases();
  }, [ensureCatalog, fetchSavedCanvases]);

  const handleCreateCanvas = (name: string) => {
    if (!name) return;
    const canvas = createEmptyCanvas(name);
    addSavedCanvas(canvas);
    setCurrentCanvas(canvas);
  };

  return (
    <div className="h-full flex flex-col">
      {/* 顶部工具条：仅展示已配置的创作供应商（管理在“设置 → 创作设置”中） */}
      <div className="h-10 px-4 flex items-center gap-3 shrink-0 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)]">
        <Palette size={14} className="text-[var(--color-accent)]" />
        <span className="text-xs text-[var(--color-text-tertiary)]">创作供应商</span>
        <div className="flex items-center gap-2 flex-1 overflow-x-auto">
          {providers.map((p) => (
            <span
              key={p.id}
              className="rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-0.5 text-11 text-[var(--color-text-secondary)]"
            >
              {p.name}
            </span>
          ))}
          {providers.length === 0 && (
            <span className="text-11 text-[var(--color-text-tertiary)]">
              暂无供应商，请到 设置 → 创作设置 添加
            </span>
          )}
        </div>
      </div>

      {/* 画布编辑器 */}
      <div className="flex-1 min-h-0">
        <CreativeCanvasEditor
          canvas={currentCanvas}
          savedCanvases={savedCanvases}
          onSelectCanvas={(id) => {
            const c = savedCanvases.find((x) => x.id === id);
            if (c) setCurrentCanvas(c);
          }}
          onCreateCanvas={handleCreateCanvas}
          onCloseCanvas={() => setCurrentCanvas(null)}
        />
      </div>
    </div>
  );
}
