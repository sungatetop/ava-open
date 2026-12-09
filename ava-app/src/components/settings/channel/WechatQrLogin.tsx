import { useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { QrCode, RefreshCw, Loader2, CheckCircle2, AlertCircle, Smartphone } from "lucide-react";
import { channelsApi } from "../../../api/channels";
import { WechatQrStatus } from "../../../types/channel";
import { useToastStore } from "../../../store/toastStore";

const STATUS_TEXT: Record<string, string> = {
  wait: "请使用手机微信扫码登录",
  scaned_but_redirect: "已扫码，正在确认…",
  confirmed: "登录成功",
  expired: "二维码已过期，请刷新",
  idle: "尚未获取二维码",
};

/** 微信扫码登录面板：获取二维码 + 轮询状态，登录成功回调。 */
export function WechatQrLogin({ onLoggedIn }: { onLoggedIn?: () => void }) {
  const { addToast } = useToastStore();
  const [qrDataUrl, setQrDataUrl] = useState<string>("");
  const [scanUrl, setScanUrl] = useState<string>("");
  const [status, setStatus] = useState<WechatQrStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [polling, setPolling] = useState(false);
  const mountedRef = useRef(true);
  const pollTimer = useRef<ReturnType<typeof setInterval> | null>(null);

  const renderQr = async (url: string) => {
    try {
      const dataUrl = await QRCode.toDataURL(url, {
        width: 220,
        margin: 1,
        // eslint-disable-next-line ava-style/no-raw-hex -- 二维码固定黑白底色（扫码识别要求）
        color: { dark: "#000000", light: "#ffffff" },
      });
      if (mountedRef.current) setQrDataUrl(dataUrl);
    } catch {
      if (mountedRef.current) setQrDataUrl("");
    }
  };

  const stopPolling = () => {
    if (pollTimer.current) {
      clearInterval(pollTimer.current);
      pollTimer.current = null;
    }
    setPolling(false);
  };

  const fetchQr = async () => {
    setLoading(true);
    try {
      const res = await channelsApi.wechatQr();
      setScanUrl(res.scan_url);
      await renderQr(res.scan_url);
      setStatus({ status: "wait", qrcode: res.qrcode_id, scan_url: res.scan_url });
      if (!polling) {
        setPolling(true);
        pollTimer.current = setInterval(pollStatus, 2000);
      }
    } catch (err) {
      addToast("error", "获取二维码失败", String(err));
    } finally {
      if (mountedRef.current) setLoading(false);
    }
  };

  const pollStatus = async () => {
    try {
      const s = await channelsApi.wechatQrStatus();
      if (!mountedRef.current) return;
      setStatus(s);
      if (s.status === "confirmed") {
        stopPolling();
        addToast("success", "微信登录成功", "已保存 token 并启动微信渠道。");
        onLoggedIn?.();
      } else if (s.status === "expired") {
        stopPolling();
        addToast("warning", "二维码已过期", "请重新获取二维码。");
      }
    } catch {
      // 轮询失败静默，等待下一次
    }
  };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      stopPolling();
    };
     
  }, []);

  const statusLabel = status ? STATUS_TEXT[status.status] ?? status.status : STATUS_TEXT.idle;
  const isConfirmed = status?.status === "confirmed";

  return (
    <div className="flex flex-col items-center gap-4 surface-panel surface-border-default p-6">
      <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
        <Smartphone size={16} className="text-[var(--color-accent)]" />
        微信扫码登录
      </div>

      <div className="relative flex h-[240px] w-[240px] items-center justify-center rounded-lg border border-[var(--color-border-default)] bg-white p-3">
        {qrDataUrl ? (
          <img src={qrDataUrl} width={220} height={220} alt="微信登录二维码" className="rounded" />
        ) : (
          <div className="flex flex-col items-center gap-2 text-[var(--color-text-tertiary)]">
            <QrCode size={40} />
            <span className="text-xs">点击下方按钮获取二维码</span>
          </div>
        )}
        {loading && (
          <div className="absolute inset-0 flex items-center justify-center rounded-lg bg-[var(--color-bg-scrim)]">
            <Loader2 size={24} className="animate-spin text-white" />
          </div>
        )}
      </div>

      <div className={`flex items-center gap-1.5 text-sm ${isConfirmed ? "text-[var(--color-success)]" : status?.status === "expired" ? "text-[var(--color-warning)]" : "text-[var(--color-text-secondary)]"}`}>
        {isConfirmed ? (
          <CheckCircle2 size={15} />
        ) : status?.status === "expired" ? (
          <AlertCircle size={15} />
        ) : (
          <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-accent)]" />
        )}
        {statusLabel}
      </div>

      <div className="flex gap-2">
        <button
          onClick={fetchQr}
          disabled={loading}
          className="flex items-center gap-1.5 rounded-lg bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
        >
          {loading ? <Loader2 size={15} className="animate-spin" /> : <RefreshCw size={15} />}
          {qrDataUrl ? "刷新二维码" : "获取二维码"}
        </button>
      </div>

      {scanUrl && (
        <div className="w-full break-all text-center text-xs text-[var(--color-text-tertiary)]">
          或使用微信「扫一扫」扫描链接：<span className="font-mono">{scanUrl}</span>
        </div>
      )}
    </div>
  );
}
