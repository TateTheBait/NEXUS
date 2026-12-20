import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "../lib/ipc";
import { isFinished, type TransferJob } from "../types/nexus";

interface TransfersStore {
  jobs: Record<number, TransferJob>;
  upsert: (j: TransferJob) => void;
  replaceAll: (js: TransferJob[]) => void;
}

export const useTransfers = create<TransfersStore>()((set) => ({
  jobs: {},
  upsert: (j) => set((s) => ({ jobs: { ...s.jobs, [j.id]: j } })),
  replaceAll: (js) => set({ jobs: Object.fromEntries(js.map((j) => [j.id, j])) }),
}));

/**
 * Subscribe to backend transfer events. `onFinished` fires once per job when it
 * reaches a final state (used to refresh affected folders).
 */
export async function startTransferSync(onFinished: (j: TransferJob) => void, onStarted: (j: TransferJob) => void): Promise<() => void> {
  const seenFinished = new Set<number>();
  const seen = new Set<number>();
  const unlisten = await listen<TransferJob>("transfer://update", (ev) => {
    const j = ev.payload;
    useTransfers.getState().upsert(j);
    if (!seen.has(j.id)) {
      seen.add(j.id);
      onStarted(j);
    }
    if (isFinished(j.status) && !seenFinished.has(j.id)) {
      seenFinished.add(j.id);
      onFinished(j);
    }
  });
  const initial = await api.transferList().catch(() => []);
  initial.forEach((j) => {
    seen.add(j.id);
    if (isFinished(j.status)) seenFinished.add(j.id);
  });
  useTransfers.getState().replaceAll(initial);
  return unlisten;
}
