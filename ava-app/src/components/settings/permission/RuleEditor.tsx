import { useEffect, useState } from "react";
import { Plus, Trash2, Save, Loader2, ScrollText } from "lucide-react";
import { sessionsApi } from "../../../api/sessions";
import { useChatStore } from "../../../store/chatStore";
import { useToastStore } from "../../../store/toastStore";
import type { PermissionRule, RulePattern, SessionRuleSet } from "../../../types/config";
import { Tooltip } from "../../common/Tooltip";

/** 规则内容模式的编辑形态：none = 无模式（工具全部调用命中）。 */
type PatternKind = "none" | "command" | "path";

function kindOf(rule: PermissionRule): PatternKind {
  return rule.pattern?.kind ?? "none";
}

/** 工作区审批规则编辑器：工具 + 内容模式 + 行为列表。
 * 经当前会话的 permission-rules 端点读写，按工作区落盘（对所有会话生效）。 */
export function RuleEditor() {
  const sessionId = useChatStore((s) => s.currentSessionId);
  const { addToast } = useToastStore();
  const [rules, setRules] = useState<PermissionRule[]>([]);
  const [riskOverrides, setRiskOverrides] = useState<SessionRuleSet["risk_overrides"]>({});
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    if (!sessionId) {
      setRules([]);
      return;
    }
    let cancelled = false;
    setLoading(true);
    sessionsApi
      .getPermissionRules(sessionId)
      .then((rs) => {
        if (cancelled) return;
        setRules(rs.rules ?? []);
        setRiskOverrides(rs.risk_overrides ?? {});
        setDirty(false);
      })
      .catch((err) => addToast("error", "加载规则失败", String(err)))
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId]);

  const markDirty = () => setDirty(true);

  const updateRule = (idx: number, patch: Partial<PermissionRule>) => {
    setRules((rs) => rs.map((r, i) => (i === idx ? { ...r, ...patch } : r)));
    markDirty();
  };

  const updatePattern = (idx: number, kind: PatternKind) => {
    setRules((rs) =>
      rs.map((r, i) => {
        if (i !== idx) return r;
        if (kind === "none") {
          const { pattern: _drop, ...rest } = r;
          return rest;
        }
        const value = r.pattern?.kind === kind ? r.pattern.value : "";
        return { ...r, pattern: { kind, value } as RulePattern };
      }),
    );
    markDirty();
  };

  const addRule = () => {
    setRules((rs) => [...rs, { tool: "", behavior: "allow" }]);
    markDirty();
  };

  const removeRule = (idx: number) => {
    setRules((rs) => rs.filter((_, i) => i !== idx));
    markDirty();
  };

  const save = async () => {
    if (!sessionId) return;
    setSaving(true);
    try {
      const cleaned: PermissionRule[] = rules
        .filter((r) => r.tool.trim())
        .map((r) => ({
          tool: r.tool.trim(),
          // 空内容的模式视为无模式（工具全部调用命中）。
          ...(r.pattern?.value ? { pattern: r.pattern } : {}),
          behavior: r.behavior,
        }));
      await sessionsApi.setPermissionRules(sessionId, { rules: cleaned, risk_overrides: riskOverrides });
      setRules(cleaned);
      setDirty(false);
      addToast("success", "已保存", "工作区审批规则已更新。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  if (!sessionId) {
    return (
      <p className="text-xs text-[var(--color-text-tertiary)]">
        打开一个会话后，可编辑其工作区的自定义审批规则（规则按工作区落盘，对该工作区所有会话生效）。
      </p>
    );
  }

  return (
    <div>
      {loading ? (
        <div className="flex items-center gap-2 py-4 text-xs text-[var(--color-text-tertiary)]">
          <Loader2 size={14} className="animate-spin" />
          加载中…
        </div>
      ) : rules.length === 0 ? (
        <div className="empty-state compact">
          <div className="es-ico">
            <ScrollText size={18} />
          </div>
          <div className="es-title">暂无规则</div>
          <div className="es-sub max-w-sm">
            添加后，命中规则的工具调用将始终放行或拒绝（deny 优先于任何档位，含完全放行）。
          </div>
        </div>
      ) : (
        <div className="space-y-2">
          <div className="grid grid-cols-[minmax(0,1fr)_130px_minmax(0,1fr)_110px_32px] items-center gap-2 text-11 text-[var(--color-text-tertiary)]">
            <span>工具名</span>
            <span>内容模式</span>
            <span>模式内容</span>
            <span>行为</span>
            <span />
          </div>
          {rules.map((rule, idx) => {
            const kind = kindOf(rule);
            return (
              <div
                key={idx}
                className="grid grid-cols-[minmax(0,1fr)_130px_minmax(0,1fr)_110px_32px] items-center gap-2"
              >
                <input
                  value={rule.tool}
                  onChange={(e) => updateRule(idx, { tool: e.target.value })}
                  placeholder="如 Bash / WriteFile"
                  className="h-8 w-full rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 text-xs text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                />
                <select
                  value={kind}
                  onChange={(e) => updatePattern(idx, e.target.value as PatternKind)}
                  className="h-8 w-full rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-1.5 text-xs text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                >
                  <option value="none">全部调用</option>
                  <option value="command">命令前缀</option>
                  <option value="path">路径 glob</option>
                </select>
                <input
                  value={rule.pattern?.value ?? ""}
                  onChange={(e) =>
                    updateRule(idx, {
                      pattern: rule.pattern
                        ? ({ kind: rule.pattern.kind, value: e.target.value } as RulePattern)
                        : undefined,
                    })
                  }
                  disabled={kind === "none"}
                  placeholder={kind === "command" ? "如 git push" : kind === "path" ? "如 src/**" : "—"}
                  className="h-8 w-full rounded-sm border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 text-xs text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] disabled:opacity-40"
                />
                <select
                  value={rule.behavior}
                  onChange={(e) => updateRule(idx, { behavior: e.target.value as PermissionRule["behavior"] })}
                  className={`h-8 w-full rounded-sm border px-1.5 text-xs outline-none focus:border-[var(--color-border-focus)] ${
                    rule.behavior === "deny"
                      ? "border-[var(--color-error)] text-[var(--color-error)]"
                      : "border-[var(--color-border-default)] text-[var(--color-text-primary)]"
                  } bg-[var(--color-bg-settings-soft)]`}
                >
                  <option value="allow">放行</option>
                  <option value="deny">拒绝</option>
                </select>
                <Tooltip content="删除规则" side="top">
                  <button
                    onClick={() => removeRule(idx)}
                    aria-label="删除规则"
                    className="flex h-8 w-8 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
                  >
                    <Trash2 size={14} />
                  </button>
                </Tooltip>
              </div>
            );
          })}
        </div>
      )}

      <div className="mt-3 flex justify-end gap-2">
        <button
          onClick={addRule}
          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-2 text-xs font-semibold text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
        >
          <Plus size={13} />
          添加规则
        </button>
        <button
          onClick={() => void save()}
          disabled={saving || !dirty}
          className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-2 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
        >
          {saving ? <Loader2 size={13} className="animate-spin" /> : <Save size={13} />}
          保存规则
        </button>
      </div>
    </div>
  );
}
