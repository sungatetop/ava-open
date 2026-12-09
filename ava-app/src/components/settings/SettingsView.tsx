import { useEffect } from "react";
import { motion } from "framer-motion";
import { useToastStore } from "../../store/toastStore";
import { useModelCatalogStore } from "../../store/modelCatalogStore";
import { SettingsTab } from "../../types/ui";
import { ModelManager } from "./model/ModelManager";
import { MemorySettings } from "./memory/MemorySettings";
import { ArchiveSettings } from "./archive/ArchiveSettings";
import { CreativeSettings } from "./creative/CreativeSettings";
import { BrowserControlSettings } from "./browser/BrowserControlSettings";
import { ComputerUseSettings } from "./computer/ComputerUseSettings";
import { UserSettings } from "./user/UserSettings";
import { UsageView } from "./usage/UsageView";
import { ButlerAvatarSettings } from "./butler/ButlerAvatarSettings";
import { PermissionSettings } from "./permission/PermissionSettings";
import { SandboxSettings } from "./sandbox/SandboxSettings";
import { DevEnvSettings } from "./devenv/DevEnvSettings";
import { ChannelSettings } from "./channel/ChannelSettings";
import { SearchSettings } from "./search/SearchSettings";
import { ComfySettings } from "./comfy/ComfySettings";
import { SttSettings } from "./voice/SttSettings";
import { TtsSettings } from "./voice/TtsSettings";
import { SquareSettings } from "./square/SquareSettings";
import { SkillLearningSettings } from "./skillLearning/SkillLearningSettings";
import { QuickCommandSettings } from "./quickCommand/QuickCommandSettings";
import { TelemetrySettings } from "./telemetry/TelemetrySettings";
import { AboutSettings } from "./about/AboutSettings";

interface SettingsViewProps {
  activeTab: SettingsTab;
}

export function SettingsView({ activeTab }: SettingsViewProps) {
  const { addToast } = useToastStore();
  // 模型引擎数据订阅 catalog store 单源（GET /v1/models 全应用唯一调用点在 store.refresh），
  // 创作侧派生视图由 store.refresh 统一驱动（原供应商 store 已退役）。
  const providers = useModelCatalogStore((s) => s.providers);
  const defaultModel = useModelCatalogStore((s) => s.defaultModel);
  const catalogStatus = useModelCatalogStore((s) => s.status);
  const catalogError = useModelCatalogStore((s) => s.error);
  const refreshCatalog = useModelCatalogStore((s) => s.refresh);
  const loading = catalogStatus === "idle" || catalogStatus === "loading";

  const hasKeyByName = (name: string): boolean => {
    const p = providers.find((x) => x.name === name);
    return Boolean(p?.has_key);
  };

  useEffect(() => {
    void refreshCatalog();
  }, [refreshCatalog]);

  useEffect(() => {
    if (catalogStatus === "error" && catalogError) addToast("error", "加载失败", catalogError);
  }, [catalogStatus, catalogError, addToast]);

  return (
    <div className="relative h-full w-full overflow-hidden bg-[var(--color-bg-settings)] theme-transition">
      {/* 转场改为即时渲染 + 120ms 淡入（原 AnimatePresence mode="wait" 需等旧页
          200ms 退场才渲染新页）：UX 报告 P2-1/P2-2 —— 等场窗口内快速点击导航项会
          「丢失」切换，且新页接入瞬间出现一帧空白。去掉退场动画避免新旧内容重叠
          抢占点击，点击即时生效、无空白帧。 */}
      <motion.div
        key={activeTab}
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        transition={{ duration: 0.12 }}
        className="h-full"
      >
          {activeTab === "model" && (
            loading ? (
              // 骨架占位：匹配供应商卡片列表的最终布局形状，避免加载完成后的跳动
              <div className="h-full overflow-hidden p-6" aria-busy="true">
                <div className="mx-auto max-w-3xl space-y-4">
                  {[0, 1].map((i) => (
                    <div
                      key={i}
                      className="surface-panel surface-border-default"
                    >
                      <div className="flex items-center gap-3">
                        <div className="h-9 w-9 animate-pulse rounded-md bg-[var(--color-bg-hover)]" />
                        <div className="flex-1 space-y-2">
                          <div className="h-3.5 w-32 animate-pulse rounded bg-[var(--color-bg-hover)]" />
                          <div className="h-3 w-48 animate-pulse rounded bg-[var(--color-bg-hover)]" />
                        </div>
                        <div className="h-7 w-16 animate-pulse rounded-md bg-[var(--color-bg-hover)]" />
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            ) : (
              <ModelManager defaultModel={defaultModel} onReload={() => void refreshCatalog()} />
            )
          )}
          {activeTab === "memory" && <MemorySettings />}
          {activeTab === "archive" && <ArchiveSettings />}
          {activeTab === "creative" && (
            <CreativeSettings engineProviders={providers} hasKey={hasKeyByName} />
          )}
          {activeTab === "comfy" && <ComfySettings />}
          {activeTab === "browser" && <BrowserControlSettings />}
          {activeTab === "search" && <SearchSettings />}
          {activeTab === "computer" && <ComputerUseSettings />}
          {activeTab === "voice" && <SttSettings />}
          {activeTab === "tts" && <TtsSettings />}
          {activeTab === "user" && <UserSettings />}
          {activeTab === "usage" && <UsageView />}
          {activeTab === "butler_avatar" && <ButlerAvatarSettings />}
          {activeTab === "permission" && <PermissionSettings />}
          {activeTab === "sandbox" && <SandboxSettings />}
          {activeTab === "devenv" && <DevEnvSettings />}
          {activeTab === "channel" && <ChannelSettings />}
          {activeTab === "square" && <SquareSettings />}
          {activeTab === "skill_learning" && <SkillLearningSettings />}
          {activeTab === "quick_command" && <QuickCommandSettings />}
          {activeTab === "telemetry" && <TelemetrySettings />}
          {activeTab === "about" && <AboutSettings />}
        </motion.div>
    </div>
  );
}
