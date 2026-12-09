/**
 * 管家设置模态窗（主窗口管家视图与独立悬浮窗共用）。
 *
 * 覆盖后端 `GET/PUT /v1/butler/settings` 的全部可写字段：
 * - 注意力：kill switch（暂停管家自主行动）、静默时段（跨午夜区间）；
 * - 成本预算（A3-2）：日派发上限 / 软硬成本（分）/ 软硬时长（分钟）；
 * - 一次性授权（A3-3）：开关 + 类别清单（缺省关闭，仅提示词语义）；
 * - 当日消耗（只读投影，PUT 不接受写入）。
 *
 * 保存走 `butlerStore.saveSettings`（字段级 patch，未改动字段不提交）。
 */

import { useEffect, useState } from "react";

import { Modal } from "../common/Modal";
import { useButlerStore } from "../../store/butlerStore";
import type { ButlerBudget } from "../../types/butler";

/** 输入框统一样式（与设置页一致：细边框 + 输入底色）。 */
const INPUT_CLS =
  "w-full rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-input)] px-2 py-1 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

/** 字段标签（浅灰、不加粗）。 */
const LABEL_CLS = "mb-1 block text-11 text-[var(--color-text-tertiary)]";

/** 字段说明（更浅一档，独占一行）。 */
const HINT_CLS = "mt-0.5 block text-10 text-[var(--color-text-tertiary)]";

/** `HH:MM` 格式校验。 */
const isHhmm = (v: string) => /^\d{2}:\d{2}$/.test(v);

/** 非负整数解析（空串/非法回退 0）。 */
function toUint(v: string): number {
  const n = Number(v.trim());
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
}

/** 分 → 元展示（两位小数）。 */
const centsToYuan = (cents: number) => (cents / 100).toFixed(2);

interface Props {
  isOpen: boolean;
  onClose: () => void;
}

export function ButlerSettingsModal({ isOpen, onClose }: Props) {
  const settings = useButlerStore((s) => s.settings);
  const [kill, setKill] = useState(false);
  const [quietOn, setQuietOn] = useState(false);
  const [start, setStart] = useState("22:00");
  const [end, setEnd] = useState("08:00");
  const [budget, setBudget] = useState<ButlerBudget | null>(null);
  const [autoOn, setAutoOn] = useState(false);
  const [categories, setCategories] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // 打开时以 store 当前设置为初值（每次打开重新同步，避免残留上次编辑）。
  useEffect(() => {
    if (!isOpen || !settings) return;
    setKill(settings.kill_switch);
    setQuietOn(settings.quiet_hours != null);
    setStart(settings.quiet_hours?.start ?? "22:00");
    setEnd(settings.quiet_hours?.end ?? "08:00");
    setBudget(settings.budget);
    setAutoOn(settings.auto_proposal?.enabled ?? false);
    setCategories((settings.auto_proposal?.categories ?? []).join("、"));
    setError(null);
  }, [isOpen, settings]);

  const quietValid = !quietOn || (isHhmm(start) && isHhmm(end));
  const budgetValid =
    budget != null &&
    budget.max_dispatches_per_day <= 200 &&
    (budget.hard_cost_cents === 0 || budget.soft_cost_cents <= budget.hard_cost_cents) &&
    (budget.hard_minutes === 0 || budget.soft_minutes <= budget.hard_minutes);

  const save = async () => {
    if (!budget) return;
    setSaving(true);
    setError(null);
    try {
      const cats = categories
        .split(/[、,，\s]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      await useButlerStore.getState().saveSettings({
        kill_switch: kill,
        quiet_hours: quietOn ? { start, end } : null,
        budget,
        auto_proposal: autoOn ? { enabled: true, categories: cats } : null,
      });
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  };

  const patchBudget = (patch: Partial<ButlerBudget>) =>
    setBudget((b) => (b ? { ...b, ...patch } : b));

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title="管家设置"
      type="confirm"
      size="lg"
      confirmText={saving ? "保存中…" : "保存"}
      onConfirm={() => void save()}
      isLoading={saving}
      closeOnBackdrop={!saving}
    >
      <div className="space-y-5">
        {/* 注意力：暂停 + 静默时段 */}
        <section>
          <h4 className="mb-2 text-12 text-[var(--color-text-secondary)]">注意力</h4>
          <label className="flex items-start gap-2 py-1">
            <input
              type="checkbox"
              className="mt-0.5"
              checked={kill}
              onChange={(e) => setKill(e.target.checked)}
            />
            <span className="text-12 text-[var(--color-text-primary)]">
              暂停管家（kill switch）
              <span className={HINT_CLS}>
                开启后不派发信件、不心跳、不代批；worker 会话不受影响
              </span>
            </span>
          </label>
          <label className="flex items-start gap-2 py-1">
            <input
              type="checkbox"
              className="mt-0.5"
              checked={quietOn}
              onChange={(e) => setQuietOn(e.target.checked)}
            />
            <span className="text-12 text-[var(--color-text-primary)]">
              静默时段
              <span className={HINT_CLS}>
                区间内的 L2/L3 汇报降级进素材池（不丢弃），晨报汇总
              </span>
            </span>
          </label>
          {quietOn ? (
            <div className="mt-1 grid grid-cols-2 gap-3 pl-6">
              <div>
                <label className={LABEL_CLS}>开始</label>
                <input
                  className={INPUT_CLS}
                  value={start}
                  onChange={(e) => setStart(e.target.value)}
                  placeholder="22:00"
                />
              </div>
              <div>
                <label className={LABEL_CLS}>结束</label>
                <input
                  className={INPUT_CLS}
                  value={end}
                  onChange={(e) => setEnd(e.target.value)}
                  placeholder="08:00"
                />
              </div>
              {!quietValid ? (
                <p className="col-span-2 text-10 text-[var(--color-error)]">
                  时间须为 HH:MM 格式
                </p>
              ) : null}
            </div>
          ) : null}
        </section>

        {/* 成本预算 */}
        <section>
          <h4 className="mb-2 text-12 text-[var(--color-text-secondary)]">成本预算</h4>
          {budget ? (
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className={LABEL_CLS}>日派发上限（0 = 不限，≤200）</label>
                <input
                  className={INPUT_CLS}
                  inputMode="numeric"
                  value={String(budget.max_dispatches_per_day)}
                  onChange={(e) =>
                    patchBudget({ max_dispatches_per_day: toUint(e.target.value) })
                  }
                />
              </div>
              <div>
                <label className={LABEL_CLS}>软成本阈值（元）</label>
                <input
                  className={INPUT_CLS}
                  inputMode="decimal"
                  value={centsToYuan(budget.soft_cost_cents)}
                  onChange={(e) =>
                    patchBudget({
                      soft_cost_cents: Math.round(Number(e.target.value || 0) * 100),
                    })
                  }
                />
              </div>
              <div>
                <label className={LABEL_CLS}>硬成本阈值（元，0 = 不限）</label>
                <input
                  className={INPUT_CLS}
                  inputMode="decimal"
                  value={centsToYuan(budget.hard_cost_cents)}
                  onChange={(e) =>
                    patchBudget({
                      hard_cost_cents: Math.round(Number(e.target.value || 0) * 100),
                    })
                  }
                />
              </div>
              <div>
                <label className={LABEL_CLS}>软时长阈值（分钟）</label>
                <input
                  className={INPUT_CLS}
                  inputMode="numeric"
                  value={String(budget.soft_minutes)}
                  onChange={(e) => patchBudget({ soft_minutes: toUint(e.target.value) })}
                />
              </div>
              <div>
                <label className={LABEL_CLS}>硬时长阈值（分钟，0 = 不限）</label>
                <input
                  className={INPUT_CLS}
                  inputMode="numeric"
                  value={String(budget.hard_minutes)}
                  onChange={(e) => patchBudget({ hard_minutes: toUint(e.target.value) })}
                />
              </div>
              <div>
                <label className={LABEL_CLS}>今日消耗（只读）</label>
                <p className="text-12 text-[var(--color-text-secondary)]">
                  派发 {settings?.spend.dispatches ?? 0} 次 · worker{" "}
                  {centsToYuan(settings?.spend.worker_cost_cents ?? 0)} 元 ·{" "}
                  {settings?.spend.worker_minutes ?? 0} 分钟
                </p>
              </div>
              {!budgetValid ? (
                <p className="col-span-2 text-10 text-[var(--color-error)]">
                  软阈值不得高于硬阈值；日派发上限须 ≤200
                </p>
              ) : null}
            </div>
          ) : (
            <p className="text-11 text-[var(--color-text-tertiary)]">设置尚未加载</p>
          )}
        </section>

        {/* 一次性授权 */}
        <section>
          <h4 className="mb-2 text-12 text-[var(--color-text-secondary)]">一次性授权</h4>
          <label className="flex items-start gap-2 py-1">
            <input
              type="checkbox"
              className="mt-0.5"
              checked={autoOn}
              onChange={(e) => setAutoOn(e.target.checked)}
            />
            <span className="text-12 text-[var(--color-text-primary)]">
              允许清单内类别的提案直接执行
              <span className={HINT_CLS}>
                缺省关闭；开启后清单外的提案仍须先请示（仅提示词语义，无机械强制）
              </span>
            </span>
          </label>
          {autoOn ? (
            <div className="mt-1 pl-6">
              <label className={LABEL_CLS}>类别清单（顿号或逗号分隔，留空 = 不限类别）</label>
              <input
                className={INPUT_CLS}
                value={categories}
                onChange={(e) => setCategories(e.target.value)}
                placeholder="依赖升级、测试补全"
              />
            </div>
          ) : null}
        </section>

        {error ? <p className="text-11 text-[var(--color-error)]">保存失败：{error}</p> : null}
      </div>
    </Modal>
  );
}
