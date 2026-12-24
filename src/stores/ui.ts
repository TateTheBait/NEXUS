import { create } from "zustand";
import type { NexusError } from "../types/nexus";

// ---- Toasts ----
export type ToastTone = "info" | "success" | "warning" | "error";
export interface Toast {
  id: number;
  tone: ToastTone;
  title: string;
  body?: string;
}

// ---- Dialogs (imperative, promise-based) ----
export interface ConfirmSpec {
  kind: "confirm";
  title: string;
  body: string;
  details?: string[];
  confirmLabel: string;
  destructive?: boolean;
  resolve: (ok: boolean) => void;
}
export interface PromptSpec {
  kind: "prompt";
  title: string;
  label: string;
  initial: string;
  confirmLabel: string;
  /** Select the name without its extension, like Explorer. */
  selectStem?: boolean;
  /** A password: shown masked, never autofilled or spell-checked. */
  secret?: boolean;
  /** A line above the field (e.g. why it's asked again). */
  note?: string;
  validate?: (v: string) => string | null;
  resolve: (v: string | null) => void;
}
export type DialogSpec = ConfirmSpec | PromptSpec;

// ---- Internal clipboard (cut/copy/paste between panes) ----
export interface ClipboardState {
  mode: "copy" | "cut";
  providerId: string;
  paths: string[];
  /** Also on the Windows clipboard, where Explorer can paste it (this PC and shares). */
  shared?: boolean;
  /** The Windows clipboard's sequence number when this was copied. */
  sequence?: number;
}

interface UiStore {
  toasts: Toast[];
  dialog: DialogSpec | null;
  clipboard: ClipboardState | null;
  toast: (t: Omit<Toast, "id">) => void;
  dismissToast: (id: number) => void;
  setDialog: (d: DialogSpec | null) => void;
  setClipboard: (c: ClipboardState | null) => void;
}

let toastId = 0;
export const useUi = create<UiStore>()((set) => ({
  toasts: [],
  dialog: null,
  clipboard: null,
  toast: (t) => {
    const id = ++toastId;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { ...t, id }] }));
    window.setTimeout(() => set((s) => ({ toasts: s.toasts.filter((x) => x.id !== id) })), t.tone === "error" ? 9000 : 4500);
  },
  dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((x) => x.id !== id) })),
  setDialog: (dialog) => set({ dialog }),
  setClipboard: (clipboard) => set({ clipboard }),
}));

export const toast = (t: Omit<Toast, "id">) => useUi.getState().toast(t);
export const toastError = (e: unknown, title = "Something went wrong") => {
  const err = e as NexusError;
  toast({ tone: "error", title, body: [err?.message ?? String(e), err?.hint].filter(Boolean).join(" ") });
};

export function confirmDialog(spec: Omit<ConfirmSpec, "kind" | "resolve">): Promise<boolean> {
  return new Promise((resolve) => useUi.getState().setDialog({ ...spec, kind: "confirm", resolve }));
}

export function promptDialog(spec: Omit<PromptSpec, "kind" | "resolve">): Promise<string | null> {
  return new Promise((resolve) => useUi.getState().setDialog({ ...spec, kind: "prompt", resolve }));
}
