import { useEffect } from "react";
import { api } from "../../lib/ipc";
import { isTabWindow } from "../../lib/tabWindow";
import { toast } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";

const KEY = "nexus.updates.v1";
const DAY = 24 * 3600 * 1000;

export interface Last {
  at: number;
  /** The version that was announced already. */
  told: string | null;
}

export function readLast(): Last {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<Last> | null;
    return { at: typeof v?.at === "number" ? v.at : 0, told: typeof v?.told === "string" ? v.told : null };
  } catch {
    return { at: 0, told: null };
  }
}

/** A clock that was set back must not stop the checks for good. */
export const isDue = (last: Last, now: number) => now - last.at >= DAY || last.at > now;

/** Ask now, say nothing on failure, and announce each version once. */
export async function checkQuietly(now = Date.now()): Promise<void> {
  const last = readLast();
  if (!isDue(last, now)) return;
  localStorage.setItem(KEY, JSON.stringify({ ...last, at: now }));
  const r = await api.updateCheck().catch(() => null);
  if (!r?.newer || r.newer === last.told) return;
  localStorage.setItem(KEY, JSON.stringify({ at: now, told: r.newer }));
  toast({ tone: "info", title: `NEXUS ${r.newer} is available`, body: "Settings › Updates has the download page." });
}

/** Once a day while NEXUS runs, if the user turned it on. */
export function useUpdateChecks() {
  const on = useWorkspace((s) => s.checkUpdates);
  useEffect(() => {
    if (!on || isTabWindow) return;
    const run = () => void checkQuietly();
    const first = window.setTimeout(run, 20_000);
    const timer = window.setInterval(run, 3600 * 1000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(timer);
    };
  }, [on]);
}
