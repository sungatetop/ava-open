// 运行入参收集弹窗：按发布 input_schema 收集运行值（对齐 Dify 调用已发布版本）。
// text → 单行输入；image → 多行本地路径（每行一个，单行传字符串）。
// 分组展示：Start 显式变量 / 发布时自动识别的输入节点参数（target 存在，
// 全部可留空——不传时使用编排内节点配置默认值）。
// 确认后经 run API 的 body.inputs 注入：显式变量由 Start 节点校验，
// 自动参数由 invoke 注入路由校验（image 路径存在性 + MIME 白名单）。

import { useEffect, useState } from "react";
import { Modal } from "../common/Modal";
import type { RunInputs, StartVariableDef } from "../../types/orchestration";

interface RunInputsDialogProps {
  open: boolean;
  variables: StartVariableDef[];
  onClose: () => void;
  onConfirm: (inputs: RunInputs) => void;
}

const inputCls =
  "w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";

/** 类型徽章文案：自动参数按注入目标细分（file_path → 文件）。 */
function typeBadge(v: StartVariableDef): string {
  if (v.var_type === "image") return "图像";
  if (v.target?.field === "file_path") return "文件";
  return "文本";
}

export function RunInputsDialog({ open, variables, onClose, onConfirm }: RunInputsDialogProps) {
  const [values, setValues] = useState<Record<string, string>>({});

  // 打开时重置为空值（每次运行重新收集，不残留上次输入）。
  useEffect(() => {
    if (open) setValues({});
  }, [open]);

  const missing = variables.filter(
    (v) => v.required && !(values[v.name] ?? "").trim(),
  );
  const canConfirm = missing.length === 0;

  const confirm = () => {
    if (!canConfirm) return;
    const inputs: RunInputs = {};
    for (const v of variables) {
      const raw = (values[v.name] ?? "").trim();
      if (v.var_type === "image") {
        const paths = raw
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean);
        if (paths.length === 1) inputs[v.name] = paths[0];
        else if (paths.length > 1) inputs[v.name] = paths;
      } else if (raw) {
        inputs[v.name] = raw;
      }
    }
    onConfirm(inputs);
  };

  const explicitVars = variables.filter((v) => !v.target);
  const autoVars = variables.filter((v) => v.target);
  const mixed = explicitVars.length > 0 && autoVars.length > 0;

  const renderVar = (v: StartVariableDef) => {
    const isEmpty = !(values[v.name] ?? "").trim();
    const invalid = v.required && isEmpty;
    return (
      <div key={v.name}>
        <label className="mb-1 flex items-center gap-1.5 text-11 font-semibold text-[var(--color-text-secondary)]">
          {v.label || v.name}
          <span className="rounded bg-[var(--color-bg-settings-soft)] px-1 py-px text-10 font-normal text-[var(--color-text-tertiary)]">
            {typeBadge(v)}
          </span>
          {v.required && <span className="text-[var(--color-error)]">*</span>}
        </label>
        {v.var_type === "image" ? (
          <textarea
            value={values[v.name] ?? ""}
            onChange={(e) => setValues((s) => ({ ...s, [v.name]: e.target.value }))}
            rows={3}
            placeholder={"本地图像路径，每行一个\nC:\\path\\to\\image.png"}
            className={`${inputCls} resize-y font-mono ${invalid ? "border-[var(--color-error)]" : ""}`}
          />
        ) : (
          <input
            value={values[v.name] ?? ""}
            onChange={(e) => setValues((s) => ({ ...s, [v.name]: e.target.value }))}
            placeholder={
              v.target
                ? "留空使用编排内默认值"
                : v.description || `文本值（模板引用 {{#节点.${v.name}#}}）`
            }
            className={`${inputCls} ${invalid ? "border-[var(--color-error)]" : ""}`}
          />
        )}
        {v.description && v.var_type === "image" && (
          <p className="mt-1 text-11 text-[var(--color-text-tertiary)]">{v.description}</p>
        )}
      </div>
    );
  };

  const groupTitle = (text: string) => (
    <p className="text-10 font-semibold uppercase tracking-wider text-[var(--color-text-tertiary)]">
      {text}
    </p>
  );

  return (
    <Modal
      isOpen={open}
      onClose={onClose}
      title="运行入参"
      type="prompt"
      confirmText="开始运行"
      onConfirm={confirm}
    >
      <div className="space-y-3">
        {(explicitVars.length > 0 || autoVars.length === 0) && (
          <>
            {mixed && groupTitle("入参变量")}
            {explicitVars.map(renderVar)}
          </>
        )}
        {autoVars.length > 0 && (
          <>
            {groupTitle("自动识别 · 来自输入节点（可留空用默认值）")}
            {autoVars.map(renderVar)}
          </>
        )}
        {!canConfirm && (
          <p className="text-11 text-[var(--color-error)]">
            必填项未填写：{missing.map((v) => v.label || v.name).join("、")}
          </p>
        )}
      </div>
    </Modal>
  );
}
