// 目录候选勾选列表（对齐 dsh web ModelListEditor）：复选框 + 搜索过滤 +
// 全选/清空；added（已在模型表）条目禁选。勾选状态由父组件持有，父组件
// 负责批量导入提交；本组件纯展示 + 选择交互。
import { useMemo, useState } from "react";
import { Loader2, Search } from "lucide-react";
import { modelKindLabel } from "../../../utils/modelKindLabels";
import type { CatalogCandidateDTO } from "../../../types/models";

export function CandidatePicker(props: {
  candidates: CatalogCandidateDTO[];
  selected: Set<string>;
  onSelectionChange: (next: Set<string>) => void;
  onRefresh: () => void;
  loading: boolean;
  /** 探测失败/为空的行内提示（父组件按错误 code 分级生成）。 */
  hint: string | null;
}) {
  const [search, setSearch] = useState("");
  const visible = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return props.candidates;
    return props.candidates.filter(
      (c) =>
        c.model_id.toLowerCase().includes(q) ||
        (c.display_name || "").toLowerCase().includes(q),
    );
  }, [props.candidates, search]);
  const selectableIds = useMemo(
    () => visible.filter((c) => !c.added).map((c) => c.model_id),
    [visible],
  );
  const allChecked =
    selectableIds.length > 0 && selectableIds.every((id) => props.selected.has(id));

  const toggle = (modelId: string, checked: boolean) => {
    const next = new Set(props.selected);
    if (checked) next.add(modelId);
    else next.delete(modelId);
    props.onSelectionChange(next);
  };

  const toggleAll = (checked: boolean) => {
    const next = new Set(props.selected);
    for (const id of selectableIds) {
      if (checked) next.add(id);
      else next.delete(id);
    }
    props.onSelectionChange(next);
  };

  return (
    <div className="mt-2 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)]">
      <div className="flex items-center gap-2 px-3 py-1.5">
        <span className="shrink-0 text-11 font-semibold text-[var(--color-text-tertiary)]">
          目录候选{props.candidates.length > 0 ? `（${props.candidates.length}）` : ""}
        </span>
        {props.candidates.length > 0 && (
          <span className="relative min-w-0 flex-1">
            <Search size={11} className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-[var(--color-text-quaternary)]" />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="搜索模型"
              className="w-full rounded border border-[var(--color-border-subtle)] bg-transparent py-0.5 pl-6 pr-2 text-11 font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] placeholder:text-[var(--color-text-quaternary)]"
            />
          </span>
        )}
        {selectableIds.length > 0 && (
          <label className="flex shrink-0 cursor-pointer items-center gap-1 text-11 font-semibold text-[var(--color-text-secondary)]">
            <input
              type="checkbox"
              checked={allChecked}
              onChange={(e) => toggleAll(e.target.checked)}
              className="h-3 w-3 accent-[var(--color-accent)]"
            />
            {allChecked ? "取消全选" : "全选"}
          </label>
        )}
        <button
          type="button"
          onClick={props.onRefresh}
          disabled={props.loading}
          className="shrink-0 cursor-pointer text-11 font-semibold text-[var(--color-accent)] disabled:cursor-not-allowed disabled:opacity-40"
        >
          {props.loading ? <Loader2 size={11} className="animate-spin" /> : null} 刷新
        </button>
      </div>
      {props.hint && <div className="px-3 pb-2 text-11 text-[var(--color-warning)]">{props.hint}</div>}
      {visible.length > 0 && (
        <div className="max-h-44 space-y-0.5 overflow-y-auto px-1.5 pb-1.5 custom-scrollbar">
          {visible.map((c) => {
            const checked = props.selected.has(c.model_id);
            return (
              <label
                key={c.model_id}
                className={`flex items-center gap-2 rounded px-2 py-1.5 text-xs transition-colors ${
                  c.added
                    ? "cursor-not-allowed opacity-40"
                    : "cursor-pointer hover:bg-[var(--color-bg-hover)]"
                }`}
                // eslint-disable-next-line ava-style/no-native-title -- 列表项悬浮展示模型全名
                title={c.display_name || c.model_id}
              >
                <input
                  type="checkbox"
                  checked={checked}
                  disabled={c.added}
                  onChange={(e) => toggle(c.model_id, e.target.checked)}
                  className="h-3.5 w-3.5 shrink-0 accent-[var(--color-accent)]"
                />
                <span className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1 py-0.5 text-11 font-semibold text-[var(--color-accent)]">
                  {modelKindLabel((c.kind || "chat") as never)}
                </span>
                <span className="min-w-0 flex-1 truncate font-medium text-[var(--color-text-primary)]">
                  {c.display_name || c.model_id}
                </span>
                <span className="shrink-0 font-mono text-11 text-[var(--color-text-tertiary)]">{c.model_id}</span>
                {c.added && <span className="shrink-0 text-11 text-[var(--color-text-quaternary)]">已添加</span>}
              </label>
            );
          })}
        </div>
      )}
    </div>
  );
}
