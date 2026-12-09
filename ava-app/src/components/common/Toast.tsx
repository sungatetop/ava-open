import { useEffect } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { X, CheckCircle, AlertCircle, Info } from "lucide-react";
import { ToastMessage } from "../../types/ui";
import { EASE_OUT, EASE_SPRING_SOFT } from "../../constants/motion";

interface ToastProps {
  toasts: ToastMessage[];
  removeToast: (id: string) => void;
}

export function ToastContainer({ toasts, removeToast }: ToastProps) {
  return (
    <div className="fixed top-16 right-4 z-[var(--z-toast)] flex flex-col gap-2 pointer-events-none">
      <AnimatePresence>
        {toasts.map((toast) => (
          <ToastItem key={toast.id} toast={toast} removeToast={removeToast} />
        ))}
      </AnimatePresence>
    </div>
  );
}

function ToastItem({ toast, removeToast }: { toast: ToastMessage; removeToast: (id: string) => void }) {
  useEffect(() => {
    const timer = setTimeout(() => {
      removeToast(toast.id);
    }, toast.duration || 5000);

    return () => clearTimeout(timer);
  }, [toast, removeToast]);

  const icons = {
    success: <CheckCircle size={18} className="text-[var(--color-success)]" />,
    error: <AlertCircle size={18} className="text-[var(--color-error)]" />,
    warning: <AlertCircle size={18} className="text-[var(--color-warning)]" />,
    info: <Info size={18} className="text-primary" />,
  };

  const bgColors = {
    success: "bg-[var(--color-success-subtle)] border-[var(--color-success-muted)] shadow-[var(--color-success)]/5",
    error: "bg-[var(--color-error-subtle)] border-[var(--color-error-muted)] shadow-[var(--color-error)]/5",
    warning: "bg-[var(--color-warning-subtle)] border-[var(--color-warning-muted)] shadow-[var(--color-warning)]/5",
    info: "bg-primary/10 border-primary/20 shadow-primary/5",
  };

  return (
    <motion.div
      /* 轻提示不做缩放：11px 正文缩放会在动画途中发虚（评审 §5.2 #11）。
         只做「右移 16px + 淡入」，进场轻微 overshoot，退场 120ms 不过冲。 */
      initial={{ opacity: 0, x: 16 }}
      animate={{ opacity: 1, x: 0 }}
      exit={{ opacity: 0, x: 16, transition: { duration: 0.12, ease: EASE_OUT } }}
      transition={{ duration: 0.2, ease: EASE_SPRING_SOFT }}
      layout
      className={`pointer-events-auto min-w-[320px] max-w-md p-5 rounded-xl border shadow-2xl flex items-start gap-4 theme-transition ${bgColors[toast.type]}`}
    >
      <div className="mt-0.5 shrink-0">{icons[toast.type]}</div>
      <div className="flex-1 min-w-0">
        <h4 className="font-semibold text-xs text-[var(--color-text-primary)] tracking-wide">{toast.title}</h4>
        <p className="text-11 text-[var(--color-text-secondary)] mt-1.5 leading-relaxed font-semibold">{toast.message}</p>
      </div>
      <button
        onClick={() => removeToast(toast.id)}
        aria-label="关闭通知"
        className="shrink-0 p-1.5 hover:bg-[var(--color-bg-hover)] rounded-md transition-all active:scale-90"
      >
        <X size={14} className="text-[var(--color-text-tertiary)] opacity-50" />
      </button>
    </motion.div>
  );
}
