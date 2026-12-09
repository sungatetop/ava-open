// 节点内嵌参数编辑（参考 Dify：核心参数直接在节点卡片内输入，无需打开属性面板）。
// 覆盖高频配置字段；高级配置（错误策略 / 变量选择器 / 采样参数等）仍走右侧属性面板。
// 控件容器阻断 mousedown/click 冒泡并带 nodrag/nopan，避免触发画布拖拽与节点选中。
// Agent 的 工具/MCP/技能 均为下拉多选（工具选项来自 TOOL_LABELS 登记表）。
// Agent 表单字段最多，默认折叠为摘要行（绑定 · 模型 · 计数 + 提示词首行），点击展开。

import { memo, useState } from "react";
import { ChevronUp, Settings2 } from "lucide-react";
import { TOOL_LABELS } from "../../../constants/toolNames";
import { MultiSelectDropdown, type SelectOption } from "../../common/MultiSelectDropdown";
import { Tooltip } from "../../common/Tooltip";
import { ModelPicker } from "../../settings/model/ModelPicker";
import { useNodeOptions } from "./useNodeOptions";
import { CREATIVE_NODE_TYPES } from "./registry";
import { CreativeInlineConfig } from "./CreativeInlineConfig";
import { ComfyInlineConfig } from "./ComfyInlineConfig";
import type { CreativeTaskType } from "../../../api/creative";
import type { NodeType } from "../../../types/orchestration";

export const labelCls = "mb-0.5 block text-11 font-semibold text-[var(--color-text-tertiary)]";
export const controlCls =
  "w-full rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-card)] px-2 py-1 text-11 text-[var(--color-text-primary)] outline-none transition-colors focus:border-[var(--color-border-focus)] disabled:cursor-not-allowed disabled:opacity-50";

/** 内置工具下拉选项（TOOL_LABELS 登记表 → value=工具名 / label=中文动作）。 */
const TOOL_OPTIONS: SelectOption[] = Object.entries(TOOL_LABELS).map(([value, label]) => ({
  value,
  label,
}));

interface InlineConfigProps {
  nodeId: string;
  type: string;
  config: Record<string, unknown>;
  /** 运行中锁定（对齐 Dify：图执行中禁止编辑节点配置）。 */
  disabled: boolean;
  onChange: (patch: Record<string, unknown>) => void;
}

/** 内嵌控件分组容器：阻断交互冒泡（不拖拽 / 不改变节点选中）。 */
export function Block({ children }: { children: React.ReactNode }) {
  return (
    <div
      className="nodrag nopan mb-1.5 space-y-1.5 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)]/50 px-2 py-1.5"
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      {children}
    </div>
  );
}

export function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div>
      <label className={labelCls}>{label}</label>
      {children}
    </div>
  );
}

/** config 中 string[] 字段（非数组返回空数组）。 */
function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((v): v is string => typeof v === "string");
}

/** 节点内嵌参数区（按类型渲染；返回 null 表示该类型不内嵌编辑）。 */
export const InlineConfig = memo(function InlineConfig({
  type,
  config,
  disabled,
  onChange,
}: InlineConfigProps) {
  const { agents, models, mcpServers, skills } = useNodeOptions(
    type === "agent",
    type === "agent" || type === "llm",
    type === "agent",
    type === "agent",
  );

  const str = (key: string): string => {
    const v = config[key];
    return typeof v === "string" ? v : "";
  };

  // Agent 表单默认折叠为摘要行（对齐 Dify 节点摘要），点击展开全量编辑。
  const [agentExpanded, setAgentExpanded] = useState(false);

  switch (type) {
    case "start":
      return (
        <Block>
          <Row label="初始输入">
            <textarea
              value={str("content")}
              onChange={(e) => onChange({ content: e.target.value })}
              rows={2}
              placeholder="Flow started"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
        </Block>
      );

    case "llm":
      return (
        <Block>
          <Row label="模型">
            <ModelPicker
              value={str("model_id")}
              onChange={(v) => onChange({ model_id: v || undefined })}
              allowEmpty
              disabled={disabled}
              buttonClassName={`${controlCls} flex items-center gap-2 text-left`}
            />
          </Row>
          <Row label="提示词">
            <textarea
              value={str("prompt")}
              onChange={(e) => onChange({ prompt: e.target.value })}
              rows={3}
              placeholder="输入提示词模板…"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
        </Block>
      );

    case "agent": {
      // 摘要行内容：「绑定名 · 模型名 · N 工具 · N MCP · N 技能」+ 提示词首行省略。
      const aid = str("agent_id");
      const agent = agents.find((a) => a.agent_type === aid);
      const mid = str("model_id");
      const model = models.find((m) => m.id === mid);
      const bits: string[] = [
        aid ? (agent ? agent.agent_name : aid) : "未绑定",
        mid ? (model ? model.displayName : mid) : "默认模型",
      ];
      const toolN = stringList(config.tools).length;
      const mcpN = stringList(config.mcp_servers).length;
      const skillN = stringList(config.skills).length;
      if (toolN > 0) bits.push(`${toolN} 工具`);
      if (mcpN > 0) bits.push(`${mcpN} MCP`);
      if (skillN > 0) bits.push(`${skillN} 技能`);
      const promptFirst = str("prompt").split("\n")[0] ?? "";

      if (!agentExpanded) {
        return (
          <Tooltip content="点击展开编辑" wrapperClassName="block">
            <div
              className="nodrag nopan flex cursor-pointer items-center gap-1 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)]/50 px-2 py-1.5 transition-colors hover:bg-[var(--color-bg-hover)]"
              onMouseDown={(e) => e.stopPropagation()}
              onClick={(e) => {
                e.stopPropagation();
                setAgentExpanded(true);
              }}
              onDoubleClick={(e) => e.stopPropagation()}
            >
              <div className="min-w-0 flex-1">
                <div className="truncate text-11 font-semibold text-[var(--color-text-secondary)]">
                  {bits.join(" · ")}
                </div>
                {promptFirst && (
                  <div className="truncate text-10 text-[var(--color-text-tertiary)]">
                    {promptFirst}
                  </div>
                )}
              </div>
              <Settings2 className="h-3 w-3 shrink-0 text-[var(--color-text-tertiary)]" />
            </div>
          </Tooltip>
        );
      }

      return (
        <Block>
          <div className="flex justify-end">
            <Tooltip content="收起">
              <button
                className="flex items-center gap-0.5 text-10 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
                onClick={() => setAgentExpanded(false)}
              >
                <ChevronUp className="h-3 w-3" />
                收起
              </button>
            </Tooltip>
          </div>
          <Row label="智能体">
            <select
              value={str("agent_id")}
              onChange={(e) => onChange({ agent_id: e.target.value || undefined })}
              disabled={disabled}
              className={controlCls}
            >
              <option value="">不绑定（仅提示词）</option>
              {agents.map((a) => (
                <option key={a.agent_type} value={a.agent_type}>
                  {a.agent_name}
                </option>
              ))}
            </select>
          </Row>
          <Row label="模型">
            <ModelPicker
              value={str("model_id")}
              onChange={(v) => onChange({ model_id: v || undefined })}
              allowEmpty
              disabled={disabled}
              buttonClassName={`${controlCls} flex items-center gap-2 text-left`}
            />
          </Row>
          <Row label="提示词">
            <textarea
              value={str("prompt")}
              onChange={(e) => onChange({ prompt: e.target.value })}
              rows={3}
              placeholder="输入提示词模板…"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
          <Row label="工具">
            <MultiSelectDropdown
              values={stringList(config.tools)}
              options={TOOL_OPTIONS}
              placeholder="留空 = 默认工具面"
              disabled={disabled}
              onChange={(next) => onChange({ tools: next })}
              emptyText="无内置工具"
            />
          </Row>
          <Row label="MCP">
            <MultiSelectDropdown
              values={stringList(config.mcp_servers)}
              options={mcpServers.map((s) => ({ value: s }))}
              placeholder="留空 = 不加载 MCP"
              disabled={disabled}
              onChange={(next) => onChange({ mcp_servers: next })}
              emptyText="尚未配置 MCP 服务"
            />
          </Row>
          <Row label="技能">
            <MultiSelectDropdown
              values={stringList(config.skills)}
              options={skills.map((s) => ({ value: s }))}
              placeholder="留空 = 不挂载技能"
              disabled={disabled}
              onChange={(next) => onChange({ skills: next })}
              emptyText="尚未安装技能"
            />
          </Row>
        </Block>
      );
    }

    case "text_assign":
      return (
        <Block>
          <Row label="文本内容">
            <textarea
              value={str("content")}
              onChange={(e) => onChange({ content: e.target.value })}
              rows={2}
              placeholder="作为 content 输出注入下游"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
        </Block>
      );

    case "http":
      return (
        <Block>
          <Row label="请求">
            <div className="flex gap-1">
              <select
                value={str("method") || "GET"}
                onChange={(e) => onChange({ method: e.target.value })}
                disabled={disabled}
                className={`${controlCls} w-16 shrink-0`}
              >
                {["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD"].map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
              <input
                value={str("url")}
                onChange={(e) => onChange({ url: e.target.value })}
                placeholder="https://api.example.com/…"
                disabled={disabled}
                className={controlCls}
              />
            </div>
          </Row>
        </Block>
      );

    case "error":
      return (
        <Block>
          <Row label="错误消息">
            <textarea
              value={str("message")}
              onChange={(e) => onChange({ message: e.target.value })}
              rows={2}
              placeholder="执行到此节点时主动抛错"
              disabled={disabled}
              className={`${controlCls} resize-y leading-relaxed`}
            />
          </Row>
        </Block>
      );

    case "comfy_workflow":
      // 节点卡紧凑形态：仅工作流选择；完整参数表单在右侧属性面板。
      return <ComfyInlineConfig config={config} disabled={disabled} onChange={onChange} compact />;

    default:
      // 创作生成家族：type 与 CreativeTaskType 同名，分流到创作表单。
      // 折叠摘要/展开容器由 CreativeInlineConfig 自管（对齐 agent 摘要模式）。
      if (CREATIVE_NODE_TYPES.has(type as NodeType)) {
        return (
          <CreativeInlineConfig
            taskType={type as CreativeTaskType}
            config={config}
            disabled={disabled}
            onChange={onChange}
          />
        );
      }
      // 逻辑/数据类节点仍走属性面板。
      return null;
  }
});
