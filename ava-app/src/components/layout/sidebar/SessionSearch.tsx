import { Search, X } from "lucide-react";

/** 侧边栏会话搜索框：按标题在本地过滤已加载的会话（B-1，无后端请求）。 */
export function SessionSearch({
  value,
  onChange,
  resultCount,
}: {
  value: string;
  onChange: (v: string) => void;
  /** 有查询词时展示的命中条数；未搜索时为 null。 */
  resultCount: number | null;
}) {
  return (
    <div className="px-2.5 pt-1.5 pb-1">
      <div className="relative">
        <Search
          size={13}
          className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
        />
        <input
          type="text"
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape" && value) {
              e.stopPropagation();
              onChange("");
            }
          }}
          placeholder="搜索会话"
          aria-label="搜索会话"
          className="field-sm h-7 w-full pl-7 pr-7 text-12 text-[var(--color-text-primary)] placeholder:text-[var(--color-text-quaternary)]"
        />
        {value && (
          <button
            onClick={() => onChange("")}
            aria-label="清除搜索"
            className="absolute right-1.5 top-1/2 grid h-4 w-4 -translate-y-1/2 place-items-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <X size={12} />
          </button>
        )}
      </div>
      {resultCount !== null && (
        <div className="px-0.5 pt-1 text-11 text-[var(--color-text-tertiary)]" role="status">
          {resultCount === 0 ? "没有匹配的会话" : `找到 ${resultCount} 个会话`}
        </div>
      )}
    </div>
  );
}
