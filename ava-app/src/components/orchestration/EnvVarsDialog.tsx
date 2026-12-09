// 图级环境变量编辑弹窗（对齐 Dify env 命名空间）：名称/值列表编辑，确认后
// 随图保存持久化；全节点可经 {{#env.<name>#}} 引用。名称须匹配
// ^[A-Za-z_][A-Za-z0-9_]*$ 且图内唯一（与后端 validate_env_vars 同约束）。

import { useEffect, useState } from "react";
import { X } from "lucide-react";
import { Modal } from "../common/Modal";
import { Tooltip } from "../common/Tooltip";
import type { EnvVar } from "../../types/orchestration";

interface EnvVarsDialogProps {
  open: boolean;
  /** 当前图环境变量（打开时复制为草稿）。 */
  vars: EnvVar[];
  onClose: () => void;
  /** 确认：回传编辑后的完整列表（随图保存）。 */
  onConfirm: (vars: EnvVar[]) => void;
}

const inputCls =
  "w-full min-w-0 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

const NAME_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

export function EnvVarsDialog({ open, vars, onClose, onConfirm }: EnvVarsDialogProps) {
  const [draft, setDraft] = useState<EnvVar[]>([]);

  // 打开时快照当前值（取消不落盘）。
  useEffect(() => {
    if (open) setDraft(vars.map((v) => ({ ...v })));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const nameInvalid = draft.some((v) => !v.name.trim() || !NAME_RE.test(v.name));
  const nameDuplicated = new Set(draft.map((v) => v.name)).size !== draft.length;
  const canConfirm = !nameInvalid && !nameDuplicated;

  const patch = (i: number, p: Partial<EnvVar>) =>
    setDraft((d) => d.map((v, idx) => (idx === i ? { ...v, ...p } : v)));

  return (
    <Modal
      isOpen={open}
      onClose={onClose}
      title="环境变量"
      type="prompt"
      confirmText="应用"
      onConfirm={() => canConfirm && onConfirm(draft)}
    >
      <div className="space-y-2">
        <p className="text-11 text-[var(--color-text-tertiary)]">
          图级变量随图保存、全节点可用，在 Prompt 等支持模板引用的字段中以{" "}
          <code className="rounded bg-[var(--color-bg-hover)] px-1">{"{{#env.名称#}}"}</code>{" "}
          引用；第一版为明文常量，请勿存放敏感密钥。
        </p>
        {draft.map((v, i) => (
          <div key={i} className="flex items-center gap-1.5">
            <input
              value={v.name}
              onChange={(e) => patch(i, { name: e.target.value })}
              placeholder="变量名"
              className={`${inputCls} w-32 shrink-0 ${
                v.name && !NAME_RE.test(v.name) ? "border-[var(--color-error)]/60" : ""
              }`}
            />
            <input
              value={typeof v.value === "string" ? v.value : JSON.stringify(v.value ?? "")}
              onChange={(e) => patch(i, { value: e.target.value })}
              placeholder="变量值"
              className={`${inputCls} min-w-0 flex-1`}
            />
            <Tooltip content="删除环境变量" side="top">
              <button
                type="button"
                onClick={() => setDraft((d) => d.filter((_, idx) => idx !== i))}
                aria-label="删除环境变量"
                className="shrink-0 rounded p-1 text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <X size={12} />
              </button>
            </Tooltip>
          </div>
        ))}
        <button
          type="button"
          onClick={() => setDraft((d) => [...d, { name: `var_${d.length + 1}`, value: "" }])}
          className="w-full dropzone py-1.5 text-11 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-accent)]"
        >
          + 添加环境变量
        </button>
        {nameInvalid && (
          <p className="text-11 text-[var(--color-error)]">
            变量名不能为空，且须匹配 ^[A-Za-z_][A-Za-z0-9_]*$
          </p>
        )}
        {!nameInvalid && nameDuplicated && (
          <p className="text-11 text-[var(--color-error)]">变量名重复</p>
        )}
      </div>
    </Modal>
  );
}
