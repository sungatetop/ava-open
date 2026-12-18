// 插件中心首屏加载骨架：对齐主页布局（标题块 + Tab/搜索行 + 卡片网格），animate-shimmer 扫光；
// reduced-motion 下由 index.css 全局降级为静止底色块。
// 从 PluginCenterView 抽出（P1-2 文件规模治理）。
export function PluginCenterSkeleton() {
  return (
    <div className="h-full overflow-hidden" aria-hidden="true">
      <div className="px-8 pt-7">
        <div className="animate-shimmer h-6 w-36 rounded-sm" />
        <div className="animate-shimmer mt-3 h-3.5 w-96 max-w-full rounded-sm" />
      </div>
      <div className="mt-4 flex items-center gap-1 border-b border-[var(--color-border-default)] px-8 pb-2">
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="animate-shimmer h-9 w-[88px] rounded-sm" />
        <div className="ml-auto mb-2 h-9 w-72 rounded-md" />
      </div>
      <div className="card-grid px-8 pb-10 pt-4">
        {Array.from({ length: 6 }, (_, i) => (
          <div key={i} className="surface-card">
            <div className="flex items-center gap-3">
              <div className="animate-shimmer h-10 w-10 shrink-0 rounded-sm" />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="animate-shimmer h-3.5 w-2/3 rounded-sm" />
                <div className="animate-shimmer h-3 w-1/3 rounded-sm" />
              </div>
            </div>
            <div className="mt-3.5 space-y-1.5">
              <div className="animate-shimmer h-3 w-full rounded-sm" />
              <div className="animate-shimmer h-3 w-4/5 rounded-sm" />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
