import { isContainer, type Entry } from "../types/nexus";

export type SortKey = "name" | "modified" | "size" | "type";
export interface SortSpec {
  key: SortKey;
  dir: "asc" | "desc";
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

export function typeLabel(e: Entry): string {
  if (isContainer(e)) return e.kind === "link" ? "Folder link" : "Folder";
  if (e.kind === "link") return "Link";
  if (e.extension) return `${e.extension.toUpperCase()} file`;
  return "File";
}

/** Folders always come first; within each group sort by the chosen key, then name. */
export function sortEntries(entries: Entry[], spec: SortSpec): Entry[] {
  const sign = spec.dir === "asc" ? 1 : -1;
  const byName = (a: Entry, b: Entry) => collator.compare(a.name, b.name);
  return [...entries].sort((a, b) => {
    const fa = isContainer(a) ? 0 : 1;
    const fb = isContainer(b) ? 0 : 1;
    if (fa !== fb) return fa - fb;
    let c = 0;
    switch (spec.key) {
      case "name":
        c = byName(a, b);
        break;
      case "modified":
        c = (a.modified ?? 0) - (b.modified ?? 0);
        break;
      case "size":
        c = (a.size ?? -1) - (b.size ?? -1);
        break;
      case "type":
        c = collator.compare(typeLabel(a), typeLabel(b));
        break;
    }
    return c !== 0 ? c * sign : byName(a, b);
  });
}

export function filterEntries(entries: Entry[], query: string, showHidden: boolean): Entry[] {
  const q = query.trim().toLowerCase();
  return entries.filter((e) => (showHidden || !(e.hidden || e.system)) && (!q || e.name.toLowerCase().includes(q)));
}
