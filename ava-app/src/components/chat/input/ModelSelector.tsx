import { useEffect, useMemo, useState } from "react";
import { Check, ChevronDown, ChevronLeft, ChevronRight, Cpu, Gauge } from "lucide-react";
import type { ReasoningEffort } from "../../../api/models";
import type { ModelRecordDTO } from "../../../types/models";
import { useModelCatalogStore } from "../../../store/modelCatalogStore";
import { useChatStore } from "../../../store/chatStore";
import { parseModelId } from "../../../utils/modelId";
import { PopoverPanel } from "../../common/PopoverPanel";
import { Tooltip } from "../../common/Tooltip";
import { ModelPickerPanel } from "../../settings/model/ModelPicker";
import { getProviderLogo } from "../../../utils/provider";

/**
 * 思考强度档位选项（对齐 dsh ModelSelect effort pane）。
 * "default" = 跟随模型管理配置（请求不带 reasoning_effort，回退模型 caps）；
 * off/low/medium/high/xhigh/max 为会话级显式覆盖档位，英文标签与后端枚举值一致。
 * 模型声明了 reasoning_efforts 时仅展示声明档位（见 effectiveEffortChoices）。
 */
const EFFORT_CHOICES: Array<{ value: "default" | ReasoningEffort; label: string; hint: string }> = [
  { value: "default", label: "跟随默认", hint: "使用模型管理中的配置" },
  { value: "off", label: "off", hint: "关闭思考，直接回答" },
  { value: "low", label: "low", hint: "轻量思考，低延迟" },
  { value: "medium", label: "medium", hint: "中等思考" },
  { value: "high", label: "high", hint: "深度思考，复杂任务" },
  { value: "xhigh", label: "xhigh", hint: "极深思考" },
  { value: "max", label: "max", hint: "最强推理，最高消耗" },
];

interface ModelSelectorProps {
  selectedModel: string;
  onModelChange: (model: string) => void;
  /** 窄容器档位（useCompactMode）：≥1 时模型名缩为「模型」。 */
  compact: number;
}

/** 模型选择器（触发器 + 两级下拉：模型列表 / 推理等级）。 */
export function ModelSelector({ selectedModel, onModelChange, compact }: ModelSelectorProps) {
  // 切换器的展开状态（智能体切换器状态内聚在 AgentSwitcher 组件中）
  const [modelOpen, setModelOpen] = useState(false);
  // 模型下拉 pane（对齐 dsh ModelSelect 两级菜单）：model=模型列表；effort=推理等级 radio。
  const [modelPane, setModelPane] = useState<"model" | "effort">("model");

  // 思考强度档位（全局 chatStore，localStorage 持久化；"default" = 跟随模型 caps）。
  const reasoningEffort = useChatStore((s) => s.reasoningEffort);
  const setReasoningEffort = useChatStore((s) => s.setReasoningEffort);

  // 对话类模型数据（按供应商分组，只展示 kind === chat）
  // 模型目录订阅（catalog store 单源；挂载时惰性 ensure 一次 GET /v1/models）。
  const catalogModels = useModelCatalogStore((s) => s.models);
  const catalogDefaultModel = useModelCatalogStore((s) => s.defaultModel);
  const ensureCatalog = useModelCatalogStore((s) => s.ensured);
  useEffect(() => {
    void ensureCatalog();
  }, [ensureCatalog]);

  // 对话类过滤口径（与设置页默认模型一致；P0-d 起列表渲染统一走 ModelPickerPanel）。
  const chatFilter = useMemo(() => (m: ModelRecordDTO) => m.kind === "chat", []);

  // 展开下拉时回到模型 pane；关闭时复位（搜索词在 ModelPickerPanel 内部，随面板卸载自清）。
  useEffect(() => {
    if (!modelOpen) setModelPane("model");
  }, [modelOpen]);

  /**
   * 当前选中模型记录（供触发器展示 + effort pane 档位声明解析）。
   * 统一 `provider:model`（冒号）格式，兼容两种存量值：完整 id 与裸模型名；
   * 解析经 parseModelId（首个冒号切分），不再做子串模糊匹配。
   */
  const currentRecord = useMemo<ModelRecordDTO | null>(() => {
    if (!selectedModel) return null;
    const exact = catalogModels.find((m) => m.id === selectedModel);
    if (exact) return exact;
    const parsed = parseModelId(selectedModel);
    if (parsed) {
      return catalogModels.find((m) => m.providerName === parsed.provider && m.modelId === parsed.modelId) ?? null;
    }
    return catalogModels.find((m) => m.modelId === selectedModel) ?? null;
  }, [selectedModel, catalogModels]);

  /**
   * 触发器展示记录：优先当前会话选择；会话空选择 = 跟随全局默认（P1-h），会话
   * 选择在目录中失配（stale id / 供应商已删）时同样回退全局默认展示（UX 报告
   * 缺陷⑦：按钮退化为裸「选择模型」而设置页显示模型名，行为不一致）。实际发送
   * 仍按选择值走后端解析，展示回退不影响发送语义。
   */
  const displayRecord = useMemo<ModelRecordDTO | null>(() => {
    if (currentRecord) return currentRecord;
    if (!catalogDefaultModel) return null;
    return (
      catalogModels.find((m) => m.id === catalogDefaultModel) ??
      catalogModels.find((m) => m.modelId === catalogDefaultModel) ??
      null
    );
  }, [currentRecord, catalogDefaultModel, catalogModels]);

  /**
   * 当前模型的推理档位声明（caps.reasoning_efforts）。存在时 effort pane 仅展示
   * 声明档位（+ default/off）；存量档位未被声明覆盖时自愈回退 default。
   */
  const declaredEfforts = useMemo<ReasoningEffort[] | null>(() => {
    const map = currentRecord?.capabilities?.reasoning_efforts;
    return map ? (Object.keys(map) as ReasoningEffort[]) : null;
  }, [currentRecord]);

  const effectiveEffortChoices = useMemo(() => {
    if (!declaredEfforts) return EFFORT_CHOICES;
    return EFFORT_CHOICES.filter(
      (c) =>
        c.value === "default" ||
        c.value === "off" ||
        declaredEfforts.includes(c.value as ReasoningEffort),
    );
  }, [declaredEfforts]);

  // 存量档位自愈：声明存在而当前档位未被覆盖时回退 default（避免显式发送非法档位）。
  useEffect(() => {
    if (
      declaredEfforts &&
      reasoningEffort !== "default" &&
      reasoningEffort !== "off" &&
      !declaredEfforts.includes(reasoningEffort)
    ) {
      setReasoningEffort("default");
    }
  }, [declaredEfforts, reasoningEffort, setReasoningEffort]);

  return (
    <div className="relative">
      <Tooltip content="选择模型" side="top">
        <button
          onClick={() => setModelOpen((v) => !v)}
          aria-label="选择模型"
          className={`input-tool-btn ${modelOpen ? "input-tool-btn-active" : ""}`}
        >
          {(() => {
            const logo = displayRecord ? getProviderLogo(displayRecord.providerName) : null;
            return logo ? (
              <img src={logo} alt="" className="h-3.5 w-3.5 rounded object-contain" />
            ) : (
              <Cpu size={14} />
            );
          })()}
          <span className="input-tool-btn-label input-tool-btn-label-model">
            {/* UX 报告 V6：compact-1 档隐藏完整模型名后按钮只剩供应商 logo
                （如 volcengine 蓝色三角）语义不可辨——改显示固定短词「模型」
                保持可读；compact-2 起整体隐藏（见 index.css 分档规则）。 */}
            {compact >= 1
              ? "模型"
              : displayRecord
                ? `${displayRecord.source === "builtin" ? "" : `${displayRecord.providerName}:`}${displayRecord.displayName}${reasoningEffort !== "default" ? ` · ${reasoningEffort}` : ""}`
                : "选择模型"}
          </span>
          <ChevronDown size={12} />
        </button>
      </Tooltip>
      {modelOpen && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setModelOpen(false)} />
      )}
      <PopoverPanel
        open={modelOpen}
        dir="up"
        className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-80 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] custom-scrollbar theme-transition"
      >
        {modelPane === "model" && (
          <ModelPickerPanel
            value={selectedModel}
            filter={chatFilter}
            emptyHint="暂无对话模型，请到设置 → 模型引擎查看"
            onEscape={() => setModelOpen(false)}
            onSelect={(id) => {
              // 把唯一 id 回写到父组件（会话级持久化，P1-h：选择即 PUT
              // /model-selection）；全局默认模型改由设置页维护，不再联动写入。
              onModelChange(id);
              setModelOpen(false);
            }}
            header={
              /* 推理等级入口（对齐 dsh ModelSelect 根菜单第二行：label + 当前值 + 右箭头） */
              <button
                onClick={() => setModelPane("effort")}
                className="mx-1.5 mb-1 flex w-[calc(100%-0.75rem)] items-center gap-2 rounded-sm px-2 py-1.5 text-left text-12 transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                <Gauge size={13} className="text-[var(--color-text-tertiary)]" />
                <span className="font-medium text-[var(--color-text-secondary)]">推理等级</span>
                <span className="ml-auto text-11 font-medium text-[var(--color-text-tertiary)]">
                  {reasoningEffort === "default" ? "跟随默认" : reasoningEffort}
                </span>
                <ChevronRight size={12} className="text-[var(--color-text-tertiary)]" />
              </button>
            }
          />
        )}
        {modelPane === "effort" && (
          <div>
            {/* 面包屑返回行（对齐 dsh 钻入层级：Esc 返回模型的菜单等价物） */}
            <button
              onClick={() => setModelPane("model")}
              className="mx-1.5 mb-1 flex w-[calc(100%-0.75rem)] items-center gap-1.5 rounded-sm px-2 py-1.5 text-left text-11 font-medium text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <ChevronLeft size={12} />
              返回模型列表
            </button>
            <div className="px-3 pb-1 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
              推理等级
            </div>
            {/* 档位 radio（对齐 dsh effort pane；声明存在时仅展示声明档位） */}
            {effectiveEffortChoices.map((choice) => {
              const selected = reasoningEffort === choice.value;
              return (
                <button
                  key={choice.value}
                  onClick={() => {
                    setReasoningEffort(choice.value);
                    setModelOpen(false);
                  }}
                  className={`flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors ${
                    selected
                      ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                      : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
                  }`}
                >
                  <span className="font-semibold">{choice.label}</span>
                  {choice.hint && (
                    <span className="truncate text-11 text-[var(--color-text-tertiary)]">{choice.hint}</span>
                  )}
                  {selected && <Check size={13} className="ml-auto shrink-0" />}
                </button>
              );
            })}
          </div>
        )}
      </PopoverPanel>
    </div>
  );
}
