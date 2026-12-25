import type { MenuEntry, MenuItem } from "../browser/BrowserMenu";

/** Something the command palette can do. */
export interface Command extends MenuItem {
  group: string;
}

export const commandsOf = (group: string, items: MenuEntry[]): Command[] => items.filter((i): i is MenuItem => i !== "sep").map((i) => ({ ...i, group }));

// Every open file pane tells what can be done there, as its menus do.
const panes = new Map<string, () => Command[]>();

export function offerCommands(paneId: string, get: () => Command[]) {
  panes.set(paneId, get);
  return () => {
    if (panes.get(paneId) === get) panes.delete(paneId);
  };
}

export const paneCommands = (paneId: string | null): Command[] => (paneId ? (panes.get(paneId)?.() ?? []) : []);

const plain = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

/**
 * The commands containing every typed word, best first: the words where a word of the label
 * begins count more than those inside one. What can't be done now comes last.
 */
export function matchCommands(all: Command[], query: string): Command[] {
  const words = plain(query).split(/\s+/).filter(Boolean);
  const scored = all.flatMap((c, i) => {
    const label = plain(c.label);
    const text = `${label} ${plain(c.group)}`;
    let score = 0;
    for (const w of words) {
      const at = text.indexOf(w);
      if (at < 0) return [];
      const starts = new RegExp(`(^|[^\\p{L}\\p{N}])${w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`, "u");
      score += label.startsWith(w) ? 4 : starts.test(label) ? 3 : label.includes(w) ? 2 : 1;
    }
    return [{ c, i, score: score - (c.disabled ? 100 : 0) }];
  });
  return scored.sort((a, b) => b.score - a.score || a.i - b.i).map((x) => x.c);
}
