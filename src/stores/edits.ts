import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/ipc";
import type { EditorList, EditSession } from "../types/nexus";

export interface EditTarget {
  providerId: string;
  path: string;
  name: string;
}

interface EditsState {
  sessions: Record<number, EditSession>;
  editors: EditorList | null;
  /** The file the "Edit with" dialog is open for. */
  editWith: EditTarget | null;
  upsert: (s: EditSession) => void;
  remove: (id: number) => void;
  replaceAll: (s: EditSession[]) => void;
  setEditors: (e: EditorList) => void;
  setEditWith: (t: EditTarget | null) => void;
}

export const useEdits = create<EditsState>((set) => ({
  sessions: {},
  editors: null,
  editWith: null,
  upsert: (s) => set((st) => ({ sessions: { ...st.sessions, [s.id]: s } })),
  remove: (id) =>
    set((st) => {
      const { [id]: _gone, ...rest } = st.sessions;
      return { sessions: rest };
    }),
  replaceAll: (list) => set({ sessions: Object.fromEntries(list.map((s) => [s.id, s])) }),
  setEditors: (editors) => set({ editors }),
  setEditWith: (editWith) => set({ editWith }),
}));

export const refreshEditors = () =>
  api
    .editorsList()
    .then((e) => useEdits.getState().setEditors(e))
    .catch(() => {});

/** Follow editing sessions (uploads, conflicts) from the backend. */
export async function startEditSync(onChange?: (s: EditSession) => void): Promise<() => void> {
  const un = await listen<EditSession>("edit://update", (ev) => {
    useEdits.getState().upsert(ev.payload);
    onChange?.(ev.payload);
  });
  useEdits.getState().replaceAll(await api.editSessions().catch(() => []));
  refreshEditors();
  return un;
}
