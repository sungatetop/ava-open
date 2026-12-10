import { useEffect } from "react";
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
 * 避免重复检查与两处状态不一致）。平台分支在 store.checkForUpdate 内聚：
 * Windows 走 Tauri updater 自动更新，macOS 走 GitHub Release 检测 + 引导手动重装。
 */
export function useUpdater() {
  const status = useUpdateStore((s) => s.status);
  const currentVersion = useUpdateStore((s) => s.currentVersion);
  const available = useUpdateStore((s) => s.available);
  const manualVersion = useUpdateStore((s) => s.manualVersion);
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
    manualVersion,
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

/** 登录后启动静默检查一次（平台分支在 store.checkForUpdate 内聚）：结果写入共享 store 并 toast 引导。 */
export function useStartupUpdateCheck(enabled: boolean) {
  const { addToast } = useToastStore();
  useEffect(() => {
    if (!enabled || !inTauri() || startupChecked) return;
    startupChecked = true;
    initUpdateVersion();
    const timer = setTimeout(async () => {
      await useUpdateStore.getState().checkForUpdate();
      const s = useUpdateStore.getState();
      if (s.manualVersion) {
        addToast(
          "info",
          "发现新版本",
          `新版本 v${s.manualVersion} 已发布。macOS 请前往 GitHub Releases 下载 DMG 重装升级（入口在用户面板或「设置 → 关于」）。`,
        );
      } else if (s.available) {
        addToast("info", "发现新版本", `新版本 v${s.available.version} 已发布，可在用户面板或「设置 → 关于」中更新。`);
      }
    }, 3000);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled]);
}
