import {
  ExternalLink,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { useEffect, useState } from "react";
import {
  computerUseApi,
  type ComputerPermissionStatus,
} from "../../../api/computerUse";
import { openExternal } from "../../../constants/helpDoc";

const SETTINGS_URL = "x-apple.systempreferences:com.apple.preference.security";

/** macOS 桌面权限状态与系统设置引导（ADR-008 D10）。 */
export function MacPermissionSettings() {
  const isMac =
    typeof navigator !== "undefined" && /Mac/i.test(navigator.platform);
  const [permissions, setPermissions] =
    useState<ComputerPermissionStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);

  const fetchPermissions = async () => {
    setLoading(true);
    setLoadFailed(false);
    try {
      setPermissions(await computerUseApi.getPermissions());
    } catch {
      setPermissions(null);
      setLoadFailed(true);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (isMac) void fetchPermissions();
  }, [isMac]);

  if (!isMac) return null;

  const rows = [
    {
      label: "辅助功能",
      granted: permissions?.accessibility,
      description: "用于读取界面元素，以及向已授权应用投递后台键鼠操作。",
      pane: "Privacy_Accessibility",
    },
    {
      label: "屏幕录制",
      granted: permissions?.screenRecording,
      description:
        "用于读取窗口标题、生成窗口截图与实时预览，不会上传整段屏幕录像。",
      pane: "Privacy_ScreenCapture",
    },
  ];

  return (
    <section className="surface-panel surface-border-default">
      <div className="mb-4 flex items-start justify-between gap-3">
        <div>
          <h3 className="text-sm font-semibold text-[var(--color-text-primary)]">
            macOS 系统权限
          </h3>
          <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
            仅检测当前权限状态，不会自动弹出系统授权窗口。
          </p>
        </div>
        <button
          type="button"
          className="btn btn-secondary btn-sm shrink-0"
          onClick={() => void fetchPermissions()}
          disabled={loading}
        >
          <RefreshCw
            className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
          />
          重新检测
        </button>
      </div>

      {loadFailed && (
        <p className="mb-3 text-xs text-[var(--color-error)]">
          权限状态查询失败，请稍后重试。
        </p>
      )}

      <div className="space-y-3">
        {rows.map((row) => {
          const statusText = row.granted
            ? "已授权"
            : permissions
              ? "未授权"
              : loading
                ? "检测中"
                : "未检测";
          return (
            <div
              key={row.label}
              className="rounded-md border border-[var(--color-border-default)] px-3 py-3"
            >
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-2">
                  {row.granted ? (
                    <ShieldCheck className="h-4 w-4 text-[var(--color-success)]" />
                  ) : (
                    <ShieldAlert
                      className={`h-4 w-4 ${
                        permissions
                          ? "text-[var(--color-warning)]"
                          : "text-[var(--color-text-tertiary)]"
                      }`}
                    />
                  )}
                  <span className="text-sm text-[var(--color-text-primary)]">
                    {row.label}
                  </span>
                  <span
                    className={`text-xs ${
                      row.granted
                        ? "text-[var(--color-success)]"
                        : permissions
                          ? "text-[var(--color-warning)]"
                          : "text-[var(--color-text-tertiary)]"
                    }`}
                  >
                    {statusText}
                  </span>
                </div>
                {permissions && !row.granted && (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm shrink-0"
                    aria-label={`打开${row.label}系统设置`}
                    onClick={() =>
                      void openExternal(`${SETTINGS_URL}?${row.pane}`)
                    }
                  >
                    <ExternalLink className="h-3.5 w-3.5" />
                    打开设置
                  </button>
                )}
              </div>
              <p className="mt-2 text-xs leading-relaxed text-[var(--color-text-secondary)]">
                {row.description}
              </p>
              <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
                系统设置 → 隐私与安全性 → {row.label}
              </p>
            </div>
          );
        })}
      </div>

      <p className="mt-3 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
        授权后请回到这里重新检测；若状态仍未更新，请重启 ava。
      </p>
    </section>
  );
}
