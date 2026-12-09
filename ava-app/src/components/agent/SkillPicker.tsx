import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Search, X } from "lucide-react";
import { skillsApi } from "../../api/skills";
import type { Skill } from "../../types/skill";
import { Tooltip } from "../common/Tooltip";

/** 技能多选器：已选项以 chips 展示（× 可移除），面板内搜索勾选技能广场技能。
 *  未选择任何技能时，运行时默认与主智能体使用相同的工具集。 */
export function SkillPicker({
  selected,
  onChange,
}: {
  selected: string[];
  onChange: (skills: string[]) => void;
}) {
  const [skills, setSkills] = useState<Skill[]>([]);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const boxRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let alive = true;
    skillsApi
      .list()
      .then((r) => {
        if (alive) setSkills(r.skills);
      })
      .catch(() => {
        if (alive) setSkills([]);
      });
    return () => {
      alive = false;
    };
  }, []);

  // 点击外部收起
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!boxRef.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);

  const q = query.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      skills.filter(
        (s) => !q || s.name.toLowerCase().includes(q) || s.description.toLowerCase().includes(q),
      ),
    [skills, q],
  );

  const toggle = (name: string) =>
    onChange(selected.includes(name) ? selected.filter((s) => s !== name) : [...selected, name]);

  return (
    <div
      ref={boxRef}
      className="relative"
      // Escape 分层第一层：仅收起面板，不退出编辑态/关弹窗
      onKeyDown={(e) => {
        if (e.key === "Escape" && open) {
          e.stopPropagation();
          setOpen(false);
        }
      }}
    >
      {/* 已选 chips；空态为占位提示。点击整体开关面板，移除按钮阻止冒泡 */}
      <div
        onClick={() => setOpen((o) => !o)}
        className="flex min-h-9 cursor-pointer flex-wrap items-center gap-1 field-sm px-1.5 py-1 transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        {selected.length === 0 ? (
          <span className="px-1 text-12 text-[var(--color-text-quaternary)]">点击从技能广场选择…</span>
        ) : (
          selected.map((s) => (
            <span
              key={s}
              className="flex items-center gap-0.5 rounded-full border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] py-0.5 pl-2 pr-0.5 font-mono text-11 text-[var(--color-text-secondary)]"
            >
              {s}
              <Tooltip content="移除" side="top">
                <button
                  type="button"
                  aria-label={`移除技能 ${s}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    toggle(s);
                  }}
                  className="flex h-3.5 w-3.5 items-center justify-center rounded-full text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)]"
                >
                  <X size={9} />
                </button>
              </Tooltip>
            </span>
          ))
        )}
      </div>

      {open && (
        <div className="absolute z-20 mt-1 w-full rounded-md bg-[var(--color-bg-panel)] p-1 shadow-[var(--shadow-xl)]">
          <div className="flex items-center gap-1.5 border-b border-[var(--color-border-subtle)] px-2 text-[var(--color-text-tertiary)]">
            <Search size={12} className="shrink-0" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索技能…"
              className="w-full bg-transparent py-2 text-12 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
            />
          </div>
          <div className="mt-1 max-h-40 overflow-y-auto">
            {filtered.map((s) => {
              const sel = selected.includes(s.name);
              return (
                <button
                  key={s.name}
                  type="button"
                  onClick={() => toggle(s.name)}
                  className={`flex w-full items-center gap-2 rounded-xs px-2.5 py-1.5 text-left transition-colors hover:bg-[var(--color-bg-hover)] ${
                    sel ? "bg-[var(--color-accent-subtle)]" : ""
                  }`}
                >
                  <span className="shrink-0 font-mono text-12 font-medium text-[var(--color-text-primary)]">
                    {s.name}
                  </span>
                  <Tooltip content={s.description} variant="multiline" side="top" wrapperClassName="min-w-0 flex-1">
                    <span className="block w-full truncate text-11 text-[var(--color-text-quaternary)]">
                      {s.description}
                    </span>
                  </Tooltip>
                  <Check
                    size={13}
                    className={`shrink-0 text-[var(--color-accent)] ${sel ? "" : "invisible"}`}
                  />
                </button>
              );
            })}
            {filtered.length === 0 && (
              <div className="px-2.5 py-2 text-center text-12 text-[var(--color-text-quaternary)]">
                无匹配技能
              </div>
            )}
          </div>
        </div>
      )}

      <p className="mt-1 text-11 text-[var(--color-text-quaternary)]">
        技能来自技能广场；未选择时默认与主智能体使用相同的工具集
      </p>
    </div>
  );
}
