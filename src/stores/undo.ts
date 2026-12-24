import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/ipc";
import type { UndoInfo } from "../types/nexus";

/** What Ctrl+Z would undo. The list itself is kept by the backend, shared by every window. */
export const useUndo = create<{ top: UndoInfo | null }>()(() => ({ top: null }));

export async function startUndoSync(): Promise<() => void> {
  const un = await listen<UndoInfo | null>("undo://changed", (ev) => useUndo.setState({ top: ev.payload }));
  useUndo.setState({ top: await api.undoPeek().catch(() => null) });
  return un;
}
