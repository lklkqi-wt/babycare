import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Check, CircleAlert, Copy, Info, LoaderCircle, Sprout, X } from "lucide-react";
import { copyText } from "../lib/api";

// ---------------------------------------------------------------------------
// Small class helper
// ---------------------------------------------------------------------------

export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(" ");
}

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

type ToastTone = "success" | "error" | "info";
interface ToastItem {
  id: number;
  message: string;
  tone: ToastTone;
}

interface ToastApi {
  notify: (message: string, tone?: ToastTone) => void;
}

const ToastContext = createContext<ToastApi | null>(null);

export function useToast(): ToastApi {
  const context = useContext(ToastContext);
  if (!context) throw new Error("useToast must be used inside ToastProvider");
  return context;
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const nextId = useRef(0);

  const notify = useCallback((message: string, tone: ToastTone = "success") => {
    const id = ++nextId.current;
    setToasts((current) => [...current.slice(-2), { id, message, tone }]);
    window.setTimeout(() => {
      setToasts((current) => current.filter((toast) => toast.id !== id));
    }, 3800);
  }, []);

  return (
    <ToastContext.Provider value={{ notify }}>
      {children}
      <div className="toast-stack" aria-live="polite">
        {toasts.map((toast) => (
          <div key={toast.id} className={cx("toast", `toast-${toast.tone}`)}>
            <span className="toast-icon">
              {toast.tone === "success" && <Check size={15} strokeWidth={2.6} />}
              {toast.tone === "error" && <CircleAlert size={16} />}
              {toast.tone === "info" && <Info size={16} />}
            </span>
            <span>{toast.message}</span>
          </div>
        ))}
      </div>
    </ToastContext.Provider>
  );
}

// ---------------------------------------------------------------------------
// Modal backdrop + confirm dialog
// ---------------------------------------------------------------------------

export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel = "确认",
  cancelLabel = "再想想",
  danger = false,
  busy = false,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  description: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  useEffect(() => {
    if (!open) return;
    const listener = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) onCancel();
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [open, busy, onCancel]);

  if (!open) return null;
  return (
    <div
      className="modal-backdrop confirm-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div className="confirm-dialog" role="alertdialog" aria-modal="true" aria-label={title}>
        <button className="icon-button confirm-close" onClick={onCancel} disabled={busy} aria-label="关闭">
          <X size={18} />
        </button>
        <div className={cx("confirm-symbol", danger && "danger")}>
          <CircleAlert size={24} />
        </div>
        <h3>{title}</h3>
        <div className="confirm-description">{description}</div>
        <div className="confirm-actions">
          <button className="btn btn-ghost" onClick={onCancel} disabled={busy}>
            {cancelLabel}
          </button>
          <button
            className={cx("btn", danger ? "btn-danger" : "btn-primary")}
            onClick={onConfirm}
            disabled={busy}
            autoFocus
          >
            {busy && <LoaderCircle size={16} className="spin" />}
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Buttons and form controls
// ---------------------------------------------------------------------------

export function Toggle({
  checked,
  onChange,
  label,
  disabled = false,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={cx("toggle", checked && "on")}
      onClick={() => onChange(!checked)}
      disabled={disabled}
    >
      <span className="toggle-thumb" />
    </button>
  );
}

export function CopyButton({
  text,
  label = "复制",
  copiedLabel = "已复制",
  className,
}: {
  text: string;
  label?: string;
  copiedLabel?: string;
  className?: string;
}) {
  const { notify } = useToast();
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className={cx("copy-button", className, copied && "copied")}
      onClick={async () => {
        const ok = await copyText(text);
        if (ok) {
          setCopied(true);
          notify("已复制到剪贴板");
          window.setTimeout(() => setCopied(false), 1800);
        } else {
          notify("复制失败，请手动选择文本复制", "error");
        }
      }}
    >
      {copied ? <Check size={14} /> : <Copy size={14} />}
      <span>{copied ? copiedLabel : label}</span>
    </button>
  );
}

export function FormField({
  label,
  htmlFor,
  hint,
  error,
  children,
  className,
}: {
  label: string;
  htmlFor?: string;
  hint?: ReactNode;
  error?: string | null;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cx("form-field", className)}>
      <label htmlFor={htmlFor}>{label}</label>
      {children}
      {error ? <p className="field-error">{error}</p> : hint ? <p className="field-hint">{hint}</p> : null}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Misc presentational pieces
// ---------------------------------------------------------------------------

export function LoadingBlock({ label = "正在整理数据…" }: { label?: string }) {
  return (
    <div className="loading-block">
      <LoaderCircle size={22} className="spin" />
      <span>{label}</span>
    </div>
  );
}

export function EmptyState({
  icon,
  title,
  description,
  action,
  compact = false,
}: {
  icon: ReactNode;
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  compact?: boolean;
}) {
  return (
    <div className={cx("empty-state", compact && "compact")}>
      <div className="empty-illustration">{icon}</div>
      <h3>{title}</h3>
      {description && <p>{description}</p>}
      {action && <div className="empty-action">{action}</div>}
    </div>
  );
}

export function Avatar({
  name,
  gender = "unknown",
  size = 38,
}: {
  name?: string | null;
  gender?: string;
  size?: number;
}) {
  const label = (name || "").trim().slice(0, 1) || "";
  return (
    <span
      className={cx("avatar", `avatar-${gender}`, !label && "avatar-empty")}
      style={{ width: size, height: size, fontSize: Math.round(size * 0.42), borderRadius: Math.round(size * 0.34) }}
      aria-hidden="true"
    >
      {label || <Sprout size={Math.round(size * 0.5)} />}
    </span>
  );
}

// ---------------------------------------------------------------------------
// Icons for the four record kinds
// ---------------------------------------------------------------------------

export function KindGlyph({ kind, size = 20 }: { kind: string; size?: number }) {
  // Inline custom glyphs keep each category recognisable at any size without
  // depending on emoji fonts.
  if (kind === "feeding") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path d="M10 3h4v3h-4z" fill="currentColor" opacity=".45" />
        <path d="M9 6h6a2 2 0 0 1 2 2v10.5a2.5 2.5 0 0 1-2.5 2.5h-5A2.5 2.5 0 0 1 7 18.5V8a2 2 0 0 1 2-2Z" stroke="currentColor" strokeWidth="1.8" />
        <path d="M7.4 14.5h9.2M7.4 17.2h9.2M9.5 9.3h5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      </svg>
    );
  }
  if (kind === "diaper") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path d="M4 6.5c2 0 3.6.3 5 1.2 1.2.8 2 2.1 3 2.1s1.8-1.3 3-2.1c1.4-.9 3-1.2 5-1.2l-1.2 9.4A3.3 3.3 0 0 1 15.5 19h-7a3.3 3.3 0 0 1-3.3-3.1L4 6.5Z" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />
        <path d="M8 12.5c2.7.9 5.3.9 8 0M9.5 16.2h5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      </svg>
    );
  }
  if (kind === "medication") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path d="m8.2 15.8 7.6-7.6a3.4 3.4 0 0 0-4.8-4.8l-7.6 7.6a3.4 3.4 0 0 0 4.8 4.8Z" transform="translate(4 4)" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />
        <path d="m8.2 7.7 4.8 4.8" transform="translate(4 4)" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
      </svg>
    );
  }
  if (kind === "weight") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <rect x="3.5" y="4.5" width="17" height="15" rx="4" stroke="currentColor" strokeWidth="1.8" />
        <path d="M8 10.3a4.3 4.3 0 0 1 8 0M12 10.5l2-2.3" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
      </svg>
    );
  }
  if (kind === "height") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <rect x="4" y="3.5" width="16" height="17" rx="4" stroke="currentColor" strokeWidth="1.8" />
        <path d="M9 16.5V8m-2.5 2.5L9 8l2.5 2.5M14 8.5h2.5M14 12h2.5M14 15.5h2.5" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    );
  }
  if (kind === "pee") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path d="M12 3.5c3.2 4 6 7.4 6 11a6 6 0 0 1-12 0c0-3.6 2.8-7 6-11Z" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />
        <path d="M9.3 14.8a2.8 2.8 0 0 0 2.7 2.2" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
      </svg>
    );
  }
  if (kind === "poop") {
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <path d="M12 4c1.7 0 2.9 1.1 2.9 2.5 0 .5-.1.9-.3 1.2 2 .3 3.1 1.8 3.1 3.6 1.2.5 1.9 1.5 1.9 2.8 0 1.2-.6 2.1-1.6 2.7.9.5 1.4 1.3 1.4 2.2H4.6c0-.9.5-1.7 1.4-2.2-1-.6-1.6-1.5-1.6-2.7 0-1.3.7-2.3 1.9-2.8 0-1.8 1.1-3.3 3.1-3.6a2.5 2.5 0 0 1-.3-1.2C9.1 5.1 10.3 4 12 4Z" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" />
        <path d="M9.5 13.2c.8.5 1.7.7 2.5.7s1.7-.2 2.5-.7" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      </svg>
    );
  }
  // growth / default: a ruler + leaf
  return <Sprout size={size} />;
}
