import React, { useEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { motion, AnimatePresence } from "framer-motion";
import { X, AlertCircle, Info, CheckCircle, AlertTriangle } from "lucide-react";
import { ModalType } from "../../types/ui";
import { EASE_OUT, EASE_SPRING_SOFT } from "../../constants/motion";
import { useNativeOverlayStore } from "../../store/nativeOverlayStore";

interface ModalProps {
  isOpen: boolean;
  onClose: () => void;
  title: React.ReactNode;
  type?: ModalType;
  size?: "sm" | "md" | "lg" | "xl" | "2xl" | "4xl" | "full";
  message?: React.ReactNode;
  children?: React.ReactNode;
  onConfirm?: () => void;
  onSecondaryConfirm?: () => void;
  confirmText?: string;
  secondaryConfirmText?: string;
  cancelText?: string;
  hideCancel?: boolean;
  isLoading?: boolean;
  hideFooter?: boolean;
  closeOnBackdrop?: boolean;
  closeOnEsc?: boolean;
}

export function Modal({
  isOpen,
  onClose,
  title,
  type = "info",
  size = "md",
  message,
  children,
  onConfirm,
  onSecondaryConfirm,
  confirmText = "确定",
  secondaryConfirmText,
  cancelText = "取消",
  hideCancel = false,
  isLoading = false,
  hideFooter = false,
  closeOnBackdrop = true,
  closeOnEsc = true,
}: ModalProps) {
  const modalRef = useRef<HTMLDivElement>(null);
  const previouslyFocused = useRef<HTMLElement | null>(null);
  const pushNativeOverlay = useNativeOverlayStore((s) => s.push);
  const popNativeOverlay = useNativeOverlayStore((s) => s.pop);

  // 用 ref 持有最新 onClose/closeOnEsc，避免内联回调导致聚焦 effect 反复重跑（造成输入失焦）。
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const closeOnEscRef = useRef(closeOnEsc);
  closeOnEscRef.current = closeOnEsc;

  // 打开期间隐藏 Tauri 原生 Webview（原生层恒在 DOM 之上，会盖住本模态框）。
  useEffect(() => {
    if (!isOpen) return;
    pushNativeOverlay();
    return () => popNativeOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen]);

  useEffect(() => {
    if (!isOpen) return;

    previouslyFocused.current = document.activeElement as HTMLElement;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && closeOnEscRef.current && !isLoading) {
        e.stopPropagation();
        onCloseRef.current();
      }
      if (e.key === "Tab" && modalRef.current) {
        const focusable = modalRef.current.querySelectorAll<HTMLElement>(
          'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };

    document.addEventListener("keydown", handleKeyDown, true);
    requestAnimationFrame(() => {
      // 优先聚焦内部首个文本输入控件（如命名输入框），避免被 dialog 聚焦覆盖导致失焦。
      const firstField = modalRef.current?.querySelector<HTMLElement>(
        "input:not([disabled]), textarea:not([disabled]), select:not([disabled])",
      );
      if (firstField) {
        firstField.focus();
        return;
      }
      modalRef.current?.focus();
    });

    return () => {
      document.removeEventListener("keydown", handleKeyDown, true);
      previouslyFocused.current?.focus?.();
    };
     
  }, [isOpen, isLoading]);

  if (!isOpen) return null;

  const iconMap = {
    info: <Info className="text-[var(--color-info)]" size={18} />,
    success: <CheckCircle className="text-[var(--color-success)]" size={18} />,
    warning: <AlertTriangle className="text-[var(--color-warning)]" size={18} />,
    error: <AlertCircle className="text-[var(--color-error)]" size={18} />,
    confirm: <AlertCircle className="text-[var(--color-accent)]" size={18} />,
    prompt: <Info className="text-[var(--color-accent)]" size={18} />,
  };

  // "error"（红色破坏性确认）也属可操作弹窗：确认按钮走 onConfirm 而非 onClose，
  // 且 action 分支的红色样式已为 error 预留（见下方 type as string 判断）。
  const isActionModal =
    type === "confirm" || type === "prompt" || type === "warning" || type === "error";

  const sizeMap = {
    sm: "max-w-sm",
    md: "max-w-md",
    lg: "max-w-lg",
    xl: "max-w-xl",
    "2xl": "max-w-2xl",
    "4xl": "max-w-4xl",
    full: "max-w-[90%]",
  };

  const handleBackdropClick = () => {
    if (closeOnBackdrop && !isLoading) onClose();
  };

  return createPortal(
    <AnimatePresence>
      <div
        className="fixed inset-0 z-[var(--z-modal-backdrop)] flex items-center justify-center p-4"
        role="presentation"
      >
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onClick={handleBackdropClick}
          className="absolute inset-0 bg-[var(--overlay-backdrop)] theme-transition"
          aria-hidden="true"
        />

        <motion.div
          ref={modalRef}
          tabIndex={-1}
          initial={{ opacity: 0, scale: 0.96, y: 16 }}
          animate={{ opacity: 1, scale: 1, y: 0 }}
          /* 进场轻微 overshoot（--ease-spring-soft），退场 140ms 纯 ease-out 不过冲：
             关窗时最后一眼不能「弹一下」，否则显得不干净。 */
          exit={{ opacity: 0, scale: 0.96, y: 16, transition: { duration: 0.14, ease: EASE_OUT } }}
          transition={{ duration: 0.2, ease: EASE_SPRING_SOFT }}
          className={`relative w-full ${sizeMap[size]} bg-[var(--color-bg-panel)] rounded-[var(--radius-panel)] shadow-[var(--shadow-float)] overflow-hidden z-[var(--z-modal)] theme-transition outline-none max-h-[85vh] flex flex-col`}
          role="dialog"
          aria-modal="true"
          aria-labelledby="modal-title"
        >
          <div className="px-5 py-4 border-b border-[var(--color-border-subtle)] flex items-center justify-between bg-[var(--color-bg-panel)] theme-transition shrink-0">
            <div className="flex items-center gap-3 min-w-0">
              <div className="w-8 h-8 rounded-md bg-[var(--color-bg-input)] flex items-center justify-center border border-[var(--color-border-subtle)] shrink-0">
                {iconMap[type]}
              </div>
              <h3 id="modal-title" className="font-semibold text-[var(--color-text-primary)] text-15 tracking-tight truncate">{title}</h3>
            </div>
            {!isLoading && (
              <button
                onClick={onClose}
                aria-label="关闭"
                className="p-1.5 text-[var(--color-text-tertiary)] hover:text-[var(--color-error)] hover:bg-[var(--color-bg-hover)] rounded-sm transition-colors shrink-0"
              >
                <X size={18} />
              </button>
            )}
          </div>

          <div className="scrollbar-on-hover p-5 overflow-y-auto custom-scrollbar">
            {message && <div className="text-[var(--color-text-primary)] text-15 leading-relaxed mb-4">{message}</div>}
            {children}
          </div>

          {!hideFooter &&
            (isActionModal ? (
              <div className="px-5 py-3 border-t border-[var(--color-border-subtle)] flex items-center justify-end gap-2 bg-[var(--color-bg-panel)] theme-transition shrink-0">
                {!hideCancel && (
                  <button
                    disabled={isLoading}
                    onClick={onClose}
                    className="px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)] border border-[var(--color-border-default)] rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                  >
                    {cancelText}
                  </button>
                )}
                {onSecondaryConfirm && secondaryConfirmText && (
                  <button
                    disabled={isLoading}
                    onClick={onSecondaryConfirm}
                    className="px-3.5 py-1.5 text-xs font-semibold text-[var(--color-accent)] bg-[var(--color-accent-subtle)] border border-[var(--color-accent-muted)] hover:bg-[var(--color-accent-muted)] rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
                  >
                    {secondaryConfirmText}
                  </button>
                )}
                <button
                  disabled={isLoading}
                  onClick={onConfirm}
                  className={`inline-flex items-center gap-1.5 px-4 py-1.5 text-xs font-semibold rounded-sm transition-colors disabled:opacity-50 disabled:cursor-not-allowed ${
                    (type as string) === "warning" || (type as string) === "error"
                      ? "bg-[var(--color-error)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-error-hover)]"
                      : "bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)]"
                  }`}
                >
                  {isLoading && <span className="w-3 h-3 border-2 border-[color-mix(in_srgb,var(--color-text-on-accent)_30%,transparent)] border-t-[var(--color-text-on-accent)] rounded-full animate-spin" />}
                  {confirmText}
                </button>
              </div>
            ) : (
              <div className="px-5 py-3 border-t border-[var(--color-border-subtle)] flex items-center justify-end bg-[var(--color-bg-panel)] theme-transition">
                <button
                  onClick={onClose}
                  className="inline-flex items-center gap-1.5 px-4 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] rounded-sm transition-colors"
                >
                  {confirmText}
                </button>
              </div>
            ))}
        </motion.div>
      </div>
    </AnimatePresence>,
    document.body
  );
}
