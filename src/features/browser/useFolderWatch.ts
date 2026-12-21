// Folder monitoring: while a pane shows a folder, the backend watches it
// (Windows change notifications on this PC and shares, polling on SFTP) and the
// listing refreshes by itself when anything changes it.
import { useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { api } from "../../lib/ipc";
import { qk } from "../queries";

export type WatchMode = "notify" | "poll" | "none";

const handlers = new Map<number, () => void>();
let listening: Promise<unknown> | null = null;
function ensureListener() {
  listening ??= listen<number>("folder://changed", (e) => handlers.get(e.payload)?.());
}

/** Watch `path` while `enabled`; returns how it is watched (null while off). */
export function useFolderWatch(providerId: string, path: string | undefined, enabled: boolean): WatchMode | null {
  const qc = useQueryClient();
  const [mode, setMode] = useState<WatchMode | null>(null);
  useEffect(() => {
    if (!path || !enabled) return;
    ensureListener();
    let id: number | null = null;
    let live = true;
    api
      .watchStart(providerId, path)
      .then((w) => {
        if (!live) return void api.watchStop(w.id);
        id = w.id;
        setMode(w.mode);
        handlers.set(w.id, () => qc.invalidateQueries({ queryKey: qk.listing(providerId, path) }));
      })
      .catch(() => setMode(null)); // Not watchable: the pane still refreshes after NEXUS's own operations and on F5.
    return () => {
      live = false;
      setMode(null);
      if (id != null) {
        handlers.delete(id);
        api.watchStop(id).catch(() => {});
      }
    };
  }, [providerId, path, enabled, qc]);
  return mode;
}
