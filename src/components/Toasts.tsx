import { AlertTriangle, CheckCircle2, Info, X, XCircle } from "lucide-react";
import { useUi } from "../stores/ui";

const TONE = {
  info: { Icon: Info, cls: "text-accent" },
  success: { Icon: CheckCircle2, cls: "text-success" },
  warning: { Icon: AlertTriangle, cls: "text-warning" },
  error: { Icon: XCircle, cls: "text-danger" },
} as const;

export function Toasts() {
  const toasts = useUi((s) => s.toasts);
  const dismiss = useUi((s) => s.dismissToast);
  return (
    <div className="pointer-events-none fixed bottom-3 right-3 z-50 flex w-80 flex-col gap-2" aria-live="polite">
      {toasts.map((t) => {
        const { Icon, cls } = TONE[t.tone];
        return (
          <div key={t.id} role={t.tone === "error" ? "alert" : "status"} className="pointer-events-auto flex gap-2 rounded-[4px] border border-line-strong bg-bg-2 p-2.5 text-[12px] shadow-xl">
            <Icon size={15} className={`mt-px shrink-0 ${cls}`} aria-hidden />
            <div className="min-w-0 flex-1">
              <div className="font-medium text-fg-1">{t.title}</div>
              {t.body && <div className="mt-0.5 text-fg-2">{t.body}</div>}
            </div>
            <button type="button" aria-label="Dismiss" className="self-start text-fg-3 hover:text-fg-1" onClick={() => dismiss(t.id)}>
              <X size={12} />
            </button>
          </div>
        );
      })}
    </div>
  );
}
