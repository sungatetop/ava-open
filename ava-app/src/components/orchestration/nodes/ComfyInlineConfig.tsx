// ComfyUI 工作流节点配置表单：完整形态（右侧属性面板）= workflow 下拉 +
// 标准覆盖项（prompt/seed/宽高）+ 按所选工作流参数目录动态渲染的具名参数
// 表单（kind→控件映射对齐 P2 运行测试模态；min/max 约束来自 P3b 参数目录）；
// 紧凑形态（compact，画布节点卡）仅保留工作流选择——参数输入收归属性面板。
// 端口与表单是同一参数的两种注入途径：连线优先，表单兜底（后端语义）。
import { memo } from "react";
import { useComfyWorkflows, useComfyWorkflowParams } from "./useComfyWorkflows";
import { Block, Row, controlCls, labelCls } from "./NodeInlineConfig";

interface ComfyInlineConfigProps {
  config: Record<string, unknown>;
  disabled: boolean;
  onChange: (patch: Record<string, unknown>) => void;
  /** 紧凑形态：仅保留工作流选择（画布节点卡）；完整参数表单在右侧属性面板。 */
  compact?: boolean;
}

const str = (config: Record<string, unknown>, key: string): string =>
  typeof config[key] === "string" ? (config[key] as string) : "";

/** 具名参数表单条目值 → 提交值（空串删除；bool 显式转换；数值转 Number）。 */
function toParamValue(kind: string, raw: string): unknown | undefined {
  if (raw === "") return undefined;
  if (kind === "bool") return raw === "true";
  if (kind === "int" || kind === "float") {
    const n = Number(raw);
    return Number.isFinite(n) ? n : undefined;
  }
  return raw;
}

export const ComfyInlineConfig = memo(function ComfyInlineConfig({
  config,
  disabled,
  onChange,
  compact,
}: ComfyInlineConfigProps) {
  const workflows = useComfyWorkflows();
  const workflowName = str(config, "workflow") || undefined;
  const { params, hasSize } = useComfyWorkflowParams(workflowName);
  const formParams = (config.params ?? {}) as Record<string, unknown>;
  const named = (params ?? []).filter((p) =>
    ["int", "float", "bool", "enum", "text"].includes(p.kind),
  );
  // 媒体参数（image/video/audio）：无表单控件，端口连线是唯一注入途径（P4a）。
  const mediaParams = (params ?? []).filter((p) =>
    ["image", "video", "audio"].includes(p.kind),
  );

  const setParam = (name: string, kind: string, raw: string) => {
    const next = { ...formParams };
    const value = toParamValue(kind, raw);
    if (value === undefined) delete next[name];
    else next[name] = value;
    onChange({ params: next });
  };

  const workflowSelect = (
    <select
      value={str(config, "workflow")}
      onChange={(e) => onChange({ workflow: e.target.value, params: {} })}
      disabled={disabled}
      className={controlCls}
    >
      <option value="">选择工作流...</option>
      {(workflows ?? []).map((w) => (
        <option key={w.name} value={w.name}>
          {w.name}
        </option>
      ))}
    </select>
  );

  // 紧凑形态（画布节点卡）：仅保留工作流选择，参数输入收归右侧属性面板。
  if (compact) {
    return (
      <Block>
        <Row label="工作流">{workflowSelect}</Row>
      </Block>
    );
  }

  return (
    <Block>
      <Row label="工作流">{workflowSelect}</Row>

      {str(config, "workflow") && (
        <>
          <Row label="提示词（可引用 {{#node.var#}}，连线时被覆盖）">
            <textarea
              value={str(config, "prompt")}
              onChange={(e) => onChange({ prompt: e.target.value })}
              rows={2}
              placeholder="留空使用工作流默认提示词"
              disabled={disabled}
              className={`${controlCls} resize-y`}
            />
          </Row>

          <div className="grid grid-cols-3 gap-1.5">
            <div>
              <label className={labelCls}>种子</label>
              <input
                type="number"
                min={0}
                value={typeof config.seed === "number" ? config.seed : ""}
                onChange={(e) =>
                  onChange({ seed: e.target.value === "" ? undefined : Number(e.target.value) })
                }
                placeholder="随机"
                disabled={disabled}
                className={controlCls}
              />
            </div>
            {hasSize && (
              <>
                <div>
                  <label className={labelCls}>宽度</label>
                  <input
                    type="number"
                    min={64}
                    step={8}
                    value={typeof config.width === "number" ? config.width : ""}
                    onChange={(e) =>
                      onChange({ width: e.target.value === "" ? undefined : Number(e.target.value) })
                    }
                    placeholder="512"
                    disabled={disabled}
                    className={controlCls}
                  />
                </div>
                <div>
                  <label className={labelCls}>高度</label>
                  <input
                    type="number"
                    min={64}
                    step={8}
                    value={typeof config.height === "number" ? config.height : ""}
                    onChange={(e) =>
                      onChange({ height: e.target.value === "" ? undefined : Number(e.target.value) })
                    }
                    placeholder="512"
                    disabled={disabled}
                    className={controlCls}
                  />
                </div>
              </>
            )}
          </div>

          {named.map((p) => {
            const raw = formParams[p.name];
            const value = raw === undefined || raw === null ? "" : String(raw);
            return (
              <div key={p.name}>
                <label className={labelCls}>
                  {p.name}
                  <span className="ml-1 font-normal opacity-70">({p.kind})</span>
                </label>
                {p.kind === "enum" ? (
                  <select
                    value={value}
                    onChange={(e) => setParam(p.name, p.kind, e.target.value)}
                    disabled={disabled}
                    className={controlCls}
                  >
                    <option value="">默认</option>
                    {(p.options ?? []).map((opt) => (
                      <option key={opt} value={opt}>
                        {opt}
                      </option>
                    ))}
                  </select>
                ) : p.kind === "bool" ? (
                  <select
                    value={value}
                    onChange={(e) => setParam(p.name, p.kind, e.target.value)}
                    disabled={disabled}
                    className={controlCls}
                  >
                    <option value="">默认</option>
                    <option value="true">true</option>
                    <option value="false">false</option>
                  </select>
                ) : p.kind === "text" ? (
                  <textarea
                    value={value}
                    onChange={(e) => setParam(p.name, p.kind, e.target.value)}
                    rows={2}
                    disabled={disabled}
                    className={`${controlCls} resize-y`}
                  />
                ) : (
                  <input
                    type="number"
                    step={p.kind === "float" ? "any" : 1}
                    min={p.min ?? undefined}
                    max={p.max ?? undefined}
                    value={value}
                    onChange={(e) => setParam(p.name, p.kind, e.target.value)}
                    disabled={disabled}
                    className={controlCls}
                  />
                )}
              </div>
            );
          })}

          {mediaParams.map((p) => (
            <div key={p.name}>
              <label className={labelCls}>
                {p.name}
                <span className="ml-1 font-normal opacity-70">({p.kind})</span>
              </label>
              <div className="text-xs opacity-60">媒体输入：连线媒体端口注入，表单不填写</div>
            </div>
          ))}
        </>
      )}
    </Block>
  );
});
