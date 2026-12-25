import * as Dialog from "@radix-ui/react-dialog";
import { AlertTriangle, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useUi, type DialogSpec } from "../stores/ui";

export const btn = {
  primary: "rounded-[3px] bg-accent-fill px-3 py-1 text-[12px] font-medium text-white hover:brightness-90 disabled:opacity-40",
  danger: "rounded-[3px] bg-danger-fill px-3 py-1 text-[12px] font-medium text-white hover:brightness-90",
  secondary: "rounded-[3px] border border-line-strong px-3 py-1 text-[12px] text-fg-1 hover:bg-bg-3",
};

export function DialogFrame({ title, children, onClose, width = 420 }: { title: string; children: React.ReactNode; onClose: () => void; width?: number }) {
  // Dialogs are unmounted rather than closed, so Radix never restores focus.
  // Put it back where it was (usually the file list) so keyboard work continues.
  const [returnTo] = useState(() => (typeof document !== "undefined" ? (document.activeElement as HTMLElement | null) : null));
  useEffect(
    () => () => {
      requestAnimationFrame(() => {
        if (returnTo?.isConnected && !document.querySelector('[role="dialog"]')) returnTo.focus({ preventScroll: true });
      });
    },
    [returnTo],
  );
  return (
    <Dialog.Root open onOpenChange={(o) => !o && onClose()}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/45" />
        <Dialog.Content
          aria-describedby={undefined}
          style={{ width }}
          className="fixed left-1/2 top-[22%] z-50 max-w-[92vw] -translate-x-1/2 rounded-[4px] border border-line-strong bg-bg-2 p-4 text-[12.5px] shadow-2xl outline-none"
        >
          <Dialog.Title className="mb-2 pr-6 text-[13px] font-semibold text-fg-1">{title}</Dialog.Title>
          <Dialog.Close aria-label="Close" title="Close (Esc)" className="absolute right-2.5 top-2.5 grid h-6 w-6 place-items-center rounded-[3px] text-fg-3 hover:bg-bg-3 hover:text-fg-1">
            <X size={13} aria-hidden />
          </Dialog.Close>
          {children}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function PromptBody({ d, close }: { d: Extract<DialogSpec, { kind: "prompt" }>; close: () => void }) {
  const [value, setValue] = useState(d.initial);
  const [touched, setTouched] = useState(false);
  const ref = useRef<HTMLInputElement>(null);
  const error = d.validate?.(value) ?? null;
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.focus();
    const dot = d.initial.lastIndexOf(".");
    if (d.selectStem && dot > 0) el.setSelectionRange(0, dot);
    else el.select();
  }, [d]);
  const submit = () => {
    setTouched(true);
    if (error) return;
    d.resolve(value);
    close();
  };
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      {d.note && <p className="mb-2 text-fg-2">{d.note}</p>}
      <label className="mb-1 block text-fg-2" htmlFor="nexus-prompt">
        {d.label}
      </label>
      <input
        id="nexus-prompt"
        ref={ref}
        type={d.secret ? "password" : "text"}
        autoComplete={d.secret ? "off" : undefined}
        spellCheck={false}
        aria-invalid={!!(touched && error)}
        aria-describedby="nexus-prompt-error"
        className={`h-7 w-full rounded-[3px] border bg-bg-0 px-2 text-fg-1 outline-none focus:border-accent ${touched && error ? "border-danger" : "border-field"}`}
        value={value}
        onChange={(e) => {
          setValue(e.target.value);
          setTouched(true);
        }}
      />
      <div id="nexus-prompt-error" className="mt-1 min-h-4 text-[11.5px] text-danger" role="alert">
        {touched && error}
      </div>
      <div className="mt-2 flex justify-end gap-2">
        <button
          type="button"
          className={btn.secondary}
          onClick={() => {
            d.resolve(null);
            close();
          }}
        >
          Cancel
        </button>
        <button type="submit" className={btn.primary} disabled={!!error}>
          {d.confirmLabel}
        </button>
      </div>
    </form>
  );
}

export function DialogHost() {
  const d = useUi((s) => s.dialog);
  const setDialog = useUi((s) => s.setDialog);
  if (!d) return null;
  const close = () => setDialog(null);
  const cancel = () => {
    if (d.kind === "confirm") d.resolve(false);
    else d.resolve(null);
    close();
  };
  return (
    <DialogFrame title={d.title} onClose={cancel}>
      {d.kind === "confirm" ? (
        <>
          <div className="flex gap-2">
            {d.destructive && <AlertTriangle size={16} className="mt-px shrink-0 text-danger" aria-hidden />}
            <p className="text-fg-1">{d.body}</p>
          </div>
          {d.details && d.details.length > 0 && (
            <ul className="mt-2 max-h-36 overflow-y-auto rounded-[3px] border border-line bg-bg-0 px-2 py-1 font-mono text-[11.5px] text-fg-2">
              {d.details.map((x) => (
                <li key={x} className="truncate">
                  {x}
                </li>
              ))}
            </ul>
          )}
          <div className="mt-4 flex justify-end gap-2">
            <button type="button" className={btn.secondary} onClick={cancel} autoFocus={d.destructive}>
              Cancel
            </button>
            <button
              type="button"
              className={d.destructive ? btn.danger : btn.primary}
              autoFocus={!d.destructive}
              onClick={() => {
                d.resolve(true);
                close();
              }}
            >
              {d.confirmLabel}
            </button>
          </div>
        </>
      ) : (
        <PromptBody d={d} close={close} />
      )}
    </DialogFrame>
  );
}
