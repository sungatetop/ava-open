import { useEffect, useState } from "react";
import { Cpu, Save } from "lucide-react";
import { useCreativeStore } from "../../../store/creativeStore";
import { CreativeDefaults } from "../../../api/creative";
import { Modal } from "../../common/Modal";
import { NODE_REGISTRY } from "../../orchestration/nodes/registry";
import { useModelCatalogStore } from "../../../store/modelCatalogStore";
import type { ProviderItem } from "../../../types/models";

/** 任务类型默认配置卡片；icon 与配色取自编排节点注册表，与画布节点同色。 */
const TASK_TYPES: { id: string; label: string; type: string; description: string }[] = [
  { id: "text_to_image", label: "文生图 (T2I)", type: "text_to_image", description: "通过文字描述生成图片" },
  { id: "text_image_to_image", label: "图生图 (TI2I)", type: "text_image_to_image", description: "基于参考图和文字生成新图片" },
  { id: "image_edit", label: "图片编辑 (Edit)", type: "image_edit", description: "对图片进行局部修改或重绘" },
  { id: "text_to_video", label: "文生视频 (T2V)", type: "text_to_video", description: "通过文字描述生成短视频" },
  { id: "text_image_to_video", label: "图生视频 (TI2V)", type: "text_image_to_video", description: "将静态图片转化为动态视频" },
  { id: "video_edit", label: "视频编辑", type: "video_edit", description: "对视频进行编辑" },
  { id: "reference_to_video", label: "参考生视频 (R2V)", type: "reference_to_video", description: "参考输入视频或图像生成新视频" },
  { id: "voice_clone", label: "声音克隆", type: "voice_clone", description: "克隆声音特征" },
  { id: "text_to_speech", label: "文本转语音 (TTS)", type: "text_to_speech", description: "将文字转换为自然的人声语音" },
  { id: "speech_to_text", label: "语音转文字 (ASR)", type: "speech_to_text", description: "将语音文件转换为文字" },
  { id: "music_generation", label: "音乐生成", type: "music_generation", description: "根据描述生成音乐" },
];

interface CreativeSettingsProps {
  /** 模型引擎的统一供应商元数据行（name/base_url/has_key），由 SettingsView 注入。 */
  engineProviders: ProviderItem[];
  /** 返回该供应商是否已配置密钥（用于创作供应商 UI 状态展示，不涉及明文）。 */
  hasKey?: (name: string) => boolean;
}

export function CreativeSettings({ engineProviders, hasKey }: CreativeSettingsProps) {
  const catalogModels = useModelCatalogStore((s) => s.models);
  const {
    providers,
    modelsByProvider,
    setEngineProviders,
    taskDefaults,
    fetchTaskDefaults,
    saveTaskDefaults,
  } = useCreativeStore();

  // 任务默认配置 Modal 状态（单步直选：草稿即完整模型 id `provider:model_id`）
  const [defaultModalOpen, setDefaultModalOpen] = useState(false);
  const [defaultTaskType, setDefaultTaskType] = useState<string>("");
  const [defaultModelId, setDefaultModelId] = useState<string>("");

  useEffect(() => {
    // 创作供应商与模型完全来自模型引擎：SettingsView 每次加载/刷新后传入
    // （models[] 平铺记录为单一数据主体，P2-d-4），创作侧不再发起独立同步。
    setEngineProviders(engineProviders, catalogModels, hasKey);
  }, [engineProviders, catalogModels, setEngineProviders, hasKey]);

  useEffect(() => {
    fetchTaskDefaults();
  }, [fetchTaskDefaults]);

  // === 任务默认配置 ===
  const openDefaultModal = (task: string) => {
    const cur = taskDefaults[task] || { provider: "", model: "" };
    setDefaultTaskType(task);
    setDefaultModelId(cur.provider && cur.model ? `${cur.provider}:${cur.model}` : "");
    setDefaultModalOpen(true);
  };

  const handleSaveDefault = async () => {
    const next: CreativeDefaults = { ...taskDefaults };
    if (defaultModelId) {
      // 完整 id 拆回 `{provider, model}`（CreativeDefaults 后端契约不变）。
      const idx = defaultModelId.indexOf(":");
      next[defaultTaskType] = {
        provider: defaultModelId.slice(0, idx),
        model: defaultModelId.slice(idx + 1),
      };
    } else {
      delete next[defaultTaskType];
    }
    try {
      await saveTaskDefaults(next);
      setDefaultModalOpen(false);
    } catch {
      // 已在 store 提示
    }
  };

  // 按任务能力匹配的模型，按供应商分组（P2-d-4 起 models[] 平铺单源；供应商仅作分组展示）。
  const taskMatchingGroups = defaultTaskType
    ? providers
        .map((p) => ({
          provider: p,
          models: (modelsByProvider[p.id] || []).filter((m) =>
            m.task_abilities?.includes(defaultTaskType as never),
          ),
        }))
        .filter((g) => g.models.length > 0)
    : [];
  // 存量默认值可能指向未声明该任务能力的模型：保留为独立分组，保证回显与可清除。
  const legacySelected =
    defaultModelId && !taskMatchingGroups.some((g) => g.models.some((m) => m.id === defaultModelId))
      ? taskDefaults[defaultTaskType] || { provider: "", model: "" }
      : null;

  const availableVendors = providers.filter((p) => {
    const ms = modelsByProvider[p.id] || [];
    return ms.some((m) => TASK_TYPES.some((t) => m.task_abilities.includes(t.type as never)));
  });

  return (
    <div className="h-full flex flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div>
          <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">创作设置</h2>
          <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
            供应商与模型统一由「模型与供应商」页管理；在此为每种创作任务类型直接选择默认模型。
          </p>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 说明条（替代原供应商卡片同步） */}
          <section className="surface-panel surface-border-default">
            <div className="flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Cpu size={16} />
              </div>
              <div className="min-w-0 flex-1">
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">创作模型统一来自「模型与供应商」</h4>
                <p className="mt-0.5 text-xs text-[var(--color-text-secondary)]">
                  当前可用于创作的供应商 <span className="font-semibold text-[var(--color-text-primary)]">{availableVendors.length}</span> 个
                </p>
              </div>
              <div className="shrink-0 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2">
                <div className="text-xs font-semibold tracking-wide text-[var(--color-text-tertiary)]">可用创作模型</div>
                <div className="mt-0.5 text-right">
                  {Object.values(modelsByProvider).reduce<number>(
                    (sum, arr) =>
                      sum +
                      arr.filter((m) => TASK_TYPES.some((t) => m.task_abilities.includes(t.type as never))).length,
                    0,
                  )}
                </div>
              </div>
            </div>
            <p className="mt-3 text-xs leading-relaxed text-[var(--color-text-secondary)]">
              创作侧不再提供独立同步。请在左侧「模型与供应商」页配置供应商密钥并使用
              <span className="mx-1 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 font-semibold">同步模型</span>
              后，可匹配的创作供应商与模型会自动出现在此页。
            </p>
          </section>

          {/* 任务类型默认配置 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center justify-between border-b border-[var(--color-border-subtle)] pb-3">
              <div>
                <h3 className="text-base font-semibold text-[var(--color-text-primary)]">创作任务默认模型</h3>
                <p className="mt-1 text-xs text-[var(--color-text-secondary)]">
                  为每种创作任务类型直接选择默认模型（按供应商分组展示），画布节点会自动采用。
                </p>
              </div>
              <span className="shrink-0 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-2.5 py-1 text-xs font-medium text-[var(--color-text-secondary)]">
                自动应用到画布节点
              </span>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
              {TASK_TYPES.map((task) => {
                const cur = taskDefaults[task.type] || { provider: "", model: "" };
                const provider = providers.find((p) => p.id === cur.provider);
                const reg = NODE_REGISTRY[task.type as keyof typeof NODE_REGISTRY];
                return (
                  <button
                    key={task.id}
                    onClick={() => openDefaultModal(task.type)}
                    className="surface-row p-4 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
                  >
                    <div className="mb-3 flex items-start gap-2.5">
                      <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-[var(--color-bg-settings-soft)]">
                        <reg.icon size={16} className={reg.color} />
                      </div>
                      <div className="min-w-0">
                        <h4 className="truncate text-sm font-semibold text-[var(--color-text-primary)]">{task.label}</h4>
                        <p className="mt-0.5 text-xs text-[var(--color-text-secondary)]">{task.description}</p>
                      </div>
                    </div>
                    {cur.provider && cur.model ? (
                      <div className="rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-card)] px-2.5 py-1.5 text-xs text-[var(--color-text-secondary)]">
                        <span className="font-semibold text-[var(--color-text-primary)]">{provider?.name || cur.provider}</span>
                        <span className="mx-1 text-[var(--color-text-tertiary)]">/</span>
                        <span className="font-mono">
                          {(
                            modelsByProvider[cur.provider] || []
                          ).find((m) => m.model_id === cur.model)?.name || cur.model}
                        </span>
                      </div>
                    ) : (
                      <div className="dropzone px-2.5 py-1.5 text-xs text-[var(--color-text-tertiary)]">
                        点击选择默认模型
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          </section>
        </div>
      </div>

      {/* 任务默认配置 Modal */}
      <Modal
        isOpen={defaultModalOpen}
        onClose={() => setDefaultModalOpen(false)}
        title="配置默认模型"
        size="md"
        hideFooter
      >
        <div className="space-y-4">
          <div>
            <label className="text-xs font-semibold text-[var(--color-text-secondary)] tracking-wide">默认模型</label>
            <select
              value={defaultModelId}
              onChange={(e) => setDefaultModelId(e.target.value)}
              className="mt-1 w-full field px-3 py-2.5 text-sm text-[var(--color-text-primary)] focus:outline-none focus:border-[var(--color-border-focus)]"
            >
              <option value="">选择模型...</option>
              {legacySelected && (
                <optgroup label="当前配置（未声明该任务能力）">
                  <option value={defaultModelId}>
                    {legacySelected.provider} / {legacySelected.model}
                  </option>
                </optgroup>
              )}
              {taskMatchingGroups.map((g) => (
                <optgroup key={g.provider.id} label={g.provider.name}>
                  {g.models.map((m) => (
                    <option key={m.id} value={m.id}>{m.name || m.model_id}</option>
                  ))}
                </optgroup>
              ))}
              {taskMatchingGroups.length === 0 && !legacySelected && (
                <option value="" disabled>暂无匹配此任务类型的模型，请到「模型与供应商」页添加或同步</option>
              )}
            </select>
            <p className="mt-1.5 text-xs text-[var(--color-text-tertiary)]">
              仅列出声明了「{TASK_TYPES.find((t) => t.type === defaultTaskType)?.label || defaultTaskType}」能力的模型；供应商仅作分组展示，无需单独选择。
            </p>
          </div>
          <div className="flex justify-end gap-2 border-t border-[var(--color-border-subtle)] pt-4">
            <button
              onClick={() => setDefaultModalOpen(false)}
              className="rounded-md px-4 py-2 text-xs font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
            >
              取消
            </button>
            <button
              onClick={handleSaveDefault}
              disabled={!defaultModelId}
              className="flex items-center gap-2 rounded-md bg-[var(--color-accent)] px-4 py-2 text-xs font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40"
            >
              <Save size={14} /> 保存配置
            </button>
          </div>
        </div>
      </Modal>
    </div>
  );
}
