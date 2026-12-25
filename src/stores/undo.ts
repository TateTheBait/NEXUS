import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/ipc";
import type { UndoState } from "../types/nexus";

/** What Ctrl+Z and Ctrl+Y would do. The lists themselves are kept by the backend, shared by every window. */
export const useUndo = create<UndoState>()(() => ({ undo: null, redo: null }));

export async function startUndoSync(): Promise<() => void> {
  const un = await listen<UndoState>("undo://changed", (ev) => useUndo.setState(ev.payload));
  useUndo.setState(await api.undoState().catch(() => ({ undo: null, redo: null })));
  return un;
}
