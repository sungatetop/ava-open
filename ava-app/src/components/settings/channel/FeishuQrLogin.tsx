import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { QrCode, RefreshCw, Loader2, CheckCircle2, AlertCircle, Smartphone, ScanLine, BadgeCheck } from "lucide-react";
import { channelsApi } from "../../../api/channels";
import { useToastStore } from "../../../store/toastStore";

/** 两步指示条步骤：待连接 → 完成。
 *
 * device-grant poll 无「已扫码」细分信号（authorization_pending 只表示
 * 未完成），扫码与确认均停留在「待连接」步骤，不展示中间的「待授权」伪状态。
 */
type Step = 0 | 1;

const STEP_LABELS = ["待连接", "完成"] as const;

const TERMINAL_TEXT: Record<string, string> = {
  denied: "你已在手机上拒绝授权，可重新开始",
  expired: "二维码已过期或已使用，请重新开始",
};

/** 根据服务端注册状态推导两步指示条当前步骤。 */
function stepOf(status: string | undefined): Step {
  if (status === "connected") return 1;
  return 0;
}

/** 飞书扫码接入面板：发起「一键创建智能体应用」注册 + 二维码 + 状态轮询。 */
export function FeishuQrLogin({
  onConnected,
  onClose,
  reauth = false,
}: {
  onConnected?: () => void;
  onClose?: () => void;
  /** 重新授权模式：对已有应用重走扫码确认（凭证失效后刷新授权）。 */
  reauth?: boolean;
}) {
  const { addToast } = useToastStore();
  const [qrDataUrl, setQrDataUrl] = useState<string>("");
  const [userCode, setUserCode] = useState<string>("");
  const [status, setStatus] = useState<string | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const mountedRef = useRef(true);
  const pollTimer = useRef<ReturnType<typeof setInterval> | null>(null);
  // 记录是否已成功连接：连接后卸载（关闭弹窗）不再发送 cancel。
  const connectedRef = useRef(false);

  const stopPolling = useCallback(() => {
    if (pollTimer.current) {
      clearInterval(pollTimer.current);
      pollTimer.current = null;
    }
  }, []);

  const start = useCallback(async () => {
    stopPolling();
    setError(null);
    setStatus(undefined);
    setLoading(true);
    try {
      const res = await channelsApi.feishuRegisterStart(reauth);
      if (!mountedRef.current) return;
      setUserCode(res.user_code);
      const dataUrl = await QRCode.toDataURL(res.qr_url, {
        width: 220,
        margin: 1,
        // eslint-disable-next-line ava-style/no-raw-hex -- 二维码固定黑白底色（扫码识别要求）
        color: { dark: "#000000", light: "#ffffff" },
      });
      if (!mountedRef.current) return;
      setQrDataUrl(dataUrl);
      setStatus("qr_ready");
      pollTimer.current = setInterval(pollStatus, 2000);
    } catch (err) {
      if (mountedRef.current) {
        setError(String(err));
        addToast("error", "发起飞书扫码失败", String(err));
      }
    } finally {
      if (mountedRef.current) setLoading(false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stopPolling]);

  const pollStatus = useCallback(async () => {
    try {
      const s = await channelsApi.feishuRegisterStatus();
      if (!mountedRef.current) return;
      setStatus(s.status);
      if (s.error) setError(s.error);
      if (s.status === "connected") {
        connectedRef.current = true;
        stopPolling();
        addToast("success", "飞书已连接", "凭证已保存，长连接已建立。");
        onConnected?.();
        // 展示成功状态片刻后自动关闭弹窗。
        setTimeout(() => {
          if (mountedRef.current) onClose?.();
        }, 1200);
      } else if (s.status === "denied" || s.status === "expired") {
        stopPolling();
      }
    } catch {
      // 轮询失败静默，等待下一次
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stopPolling]);

  useEffect(() => {
    mountedRef.current = true;
    start();
    return () => {
      mountedRef.current = false;
      stopPolling();
      // 仍在等待扫码/授权时关闭面板 → 取消后台轮询会话。
      if (!connectedRef.current) {
        channelsApi.feishuRegisterCancel().catch(() => {});
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const currentStep = stepOf(status);
  const terminalText = status && TERMINAL_TEXT[status];
  const isWaiting = status === "qr_ready";

  return (
    <div className="flex flex-col items-center gap-4">
      {/* 两步指示条 */}
      <div className="flex w-full items-center justify-center gap-2">
        {STEP_LABELS.map((label, i) => (
          <div key={label} className="flex items-center gap-2">
            <div
              className={`flex items-center gap-1.5 rounded-full px-3 py-1 text-xs font-semibold transition-colors ${
                i < currentStep
                  ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                  : i === currentStep
                    ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                    : "bg-[var(--color-bg-settings-soft)] text-[var(--color-text-tertiary)]"
              }`}
            >
              {i < currentStep ? <CheckCircle2 size={12} /> : <span className={`h-1.5 w-1.5 rounded-full ${i === currentStep ? "bg-[var(--color-accent)]" : "bg-[var(--color-text-tertiary)]"}`} />}
              {label}
            </div>
            {i < STEP_LABELS.length - 1 && (
              <span className="h-px w-5 bg-[var(--color-border-default)]" />
            )}
          </div>
        ))}
      </div>

      {/* 二维码 */}
      <div className="relative flex h-[220px] w-[220px] items-center justify-center rounded-lg border border-[var(--color-border-default)] bg-white p-3">
        {qrDataUrl ? (
          <img src={qrDataUrl} width={200} height={200} alt="飞书扫码二维码" className="rounded" />
        ) : (
          <div className="flex flex-col items-center gap-2 text-[var(--color-text-tertiary)]">
            <QrCode size={40} />
            <span className="text-xs">正在生成二维码…</span>
          </div>
        )}
        {loading && (
          <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-[var(--color-bg-scrim)]">
            <Loader2 size={24} className="animate-spin text-white" />
          </div>
        )}
        {/* 终态遮罩：拒绝 / 过期 → 重新开始 */}
        {(status === "denied" || status === "expired" || error) && (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 rounded-lg bg-[var(--color-bg-scrim-strong)] px-4 text-center">
            <AlertCircle size={22} className="text-[var(--color-warning)]" />
            <span className="text-xs text-white">{terminalText ?? "发起失败，请重试"}</span>
            <button
              onClick={start}
              className="mt-1 flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              <RefreshCw size={12} />
              重新开始
            </button>
          </div>
        )}
        {/* 成功遮罩 */}
        {status === "connected" && (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 rounded-lg bg-[var(--color-success)]/90">
            <BadgeCheck size={28} className="text-white" />
            <span className="text-sm font-semibold text-white">连接成功</span>
          </div>
        )}
      </div>

      {/* 状态提示 */}
      <div
        className={`flex items-center gap-1.5 text-sm ${
          status === "connected"
            ? "text-[var(--color-success)]"
            : status === "denied" || status === "expired" || error
              ? "text-[var(--color-warning)]"
              : "text-[var(--color-text-secondary)]"
        }`}
      >
        {status === "connected" ? (
          <CheckCircle2 size={15} />
        ) : isWaiting ? (
          <>
            <ScanLine size={15} />
            请使用飞书 App 扫描二维码，并在手机上确认授权
          </>
        ) : (
          <Loader2 size={15} className="animate-spin" />
        )}
        {userCode && isWaiting && (
          <span className="ml-1 font-mono text-xs text-[var(--color-text-tertiary)]">
            确认码 {userCode}
          </span>
        )}
      </div>

      <div className="w-full break-all text-center text-xs text-[var(--color-text-tertiary)]">
        <div className="flex items-center justify-center gap-1.5">
          <Smartphone size={12} />
          {reauth
            ? "扫码确认后为现有应用刷新授权凭证，无需重新创建"
            : "扫码后飞书将自动创建应用并开通机器人权限，无需手动配置"}
        </div>
      </div>
    </div>
  );
}
