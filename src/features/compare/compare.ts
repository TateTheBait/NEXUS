// Folder comparison helpers: pure, so they can be tested.
import { usesWindowsPaths, type CompareRow, type Diff } from "../../types/nexus";

export type Direction = "to_right" | "to_left";

/** Words for every difference; the colour is never the only signal. */
export const DIFF_LABEL: Record<Diff, string> = {
  same: "Same",
  left_only: "Only left",
  right_only: "Only right",
  left_newer: "Left newer",
  right_newer: "Right newer",
  different: "Different",
  kind_mismatch: "File vs folder",
  skipped: "Skipped",
};

export type Filter = "differences" | "all" | "left_only" | "right_only" | "newer" | "same";
export const FILTERS: { id: Filter; label: string }[] = [
  { id: "differences", label: "Differences" },
  { id: "left_only", label: "Only left" },
  { id: "right_only", label: "Only right" },
  { id: "newer", label: "Changed" },
  { id: "same", label: "Same" },
  { id: "all", label: "All" },
];

export function matches(f: Filter, d: Diff): boolean {
  switch (f) {
    case "all":
      return true;
    case "differences":
      return d !== "same";
    case "newer":
      return d === "left_newer" || d === "right_newer" || d === "different";
    default:
      return d === f;
  }
}

/** `root` + a "/"-separated relative path, in the provider's own path style. */
export function joinRel(providerId: string, root: string, rel: string): string {
  const sep = usesWindowsPaths(providerId) ? "\\" : "/";
  const r = rel.split("/").filter(Boolean).join(sep);
  if (!r) return root;
  return root.endsWith(sep) ? `${root}${r}` : `${root}${sep}${r}`;
}

const parentRel = (rel: string) => (rel.includes("/") ? rel.slice(0, rel.lastIndexOf("/")) : "");

export interface CopyPlan {
  /** One transfer per destination folder. */
  groups: { destination: string; sources: string[] }[];
  /** Items that will replace something on the other side. */
  replaces: number;
  /** Selected rows that can't be copied in this direction (missing on the source side, file vs folder, skipped). */
  ignored: number;
}

/** Plan copying the selected rows from one side to the other. */
export function planCopy(rows: CompareRow[], dir: Direction, left: { providerId: string; path: string }, right: { providerId: string; path: string }): CopyPlan {
  const [src, dst] = dir === "to_right" ? [left, right] : [right, left];
  const groups = new Map<string, string[]>();
  let replaces = 0;
  let ignored = 0;
  for (const r of rows) {
    const from = dir === "to_right" ? r.left : r.right;
    const to = dir === "to_right" ? r.right : r.left;
    if (!from || r.diff === "kind_mismatch" || r.diff === "skipped" || r.diff === "same") {
      ignored++;
      continue;
    }
    if (to) replaces++;
    const destination = joinRel(dst.providerId, dst.path, parentRel(r.rel));
    const list = groups.get(destination) ?? [];
    list.push(joinRel(src.providerId, src.path, r.rel));
    groups.set(destination, list);
  }
  return { groups: [...groups].map(([destination, sources]) => ({ destination, sources })), replaces, ignored };
}
