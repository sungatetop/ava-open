import { useEffect } from "react";
import { check } from "@tauri-apps/plugin-updater";
import { useToastStore } from "../store/toastStore";
import {
  useUpdateStore,
  initUpdateVersion,
  inTauri,
  type UpdateStatus,
  type UpdateProgress,
} from "../store/updateStore";

export type { UpdateStatus, UpdateProgress };

/**
 * 应用内更新 hook：状态与操作收敛在 updateStore（用户面板「软件更新」与「设置 → 关于」共享，
 * 避免重复检查与两处状态不一致）。
 */
export function useUpdater() {
  const status = useUpdateStore((s) => s.status);
  const currentVersion = useUpdateStore((s) => s.currentVersion);
  const available = useUpdateStore((s) => s.available);
  const progress = useUpdateStore((s) => s.progress);
  const error = useUpdateStore((s) => s.error);
  const rawError = useUpdateStore((s) => s.rawError);
  const needsRestart = useUpdateStore((s) => s.needsRestart);
  const checkForUpdate = useUpdateStore((s) => s.checkForUpdate);
  const downloadAndInstall = useUpdateStore((s) => s.downloadAndInstall);
  const restartApp = useUpdateStore((s) => s.restartApp);

  return {
    status,
    currentVersion,
    available,
    progress,
    error,
    rawError,
    needsRestart,
    inTauri: inTauri(),
    checkForUpdate,
    downloadAndInstall,
    restartApp,
  };
}

let startupChecked = false;

/** 登录后启动静默检查一次：结果写入共享 store（用户面板「软件更新」入口 + 「设置 → 关于」），并 toast 引导。 */
export function useStartupUpdateCheck(enabled: boolean) {
  const { addToast } = useToastStore();
  useEffect(() => {
    if (!enabled || !inTauri() || startupChecked) return;
    startupChecked = true;
    initUpdateVersion();
    const timer = setTimeout(() => {
      check()
        .then((update) => {
          useUpdateStore.getState().applyStartupCheck(update ?? null);
          if (update) {
            addToast("info", "发现新版本", `新版本 v${update.version} 已发布，可在用户面板或「设置 → 关于」中更新。`);
          }
        })
        .catch(() => {
          // 启动检查静默失败：网络不可用或未发布更新配置，不打扰用户。
        });
    }, 3000);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled]);
}
