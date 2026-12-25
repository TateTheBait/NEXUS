import type { Selection } from "../../stores/workspace";

/** The ".." row. It can have the cursor but is never selected; no real path looks like this. */
export const UP = "..";

export const withoutUp = (s: Selection): Selection => (s.selection.includes(UP) ? { ...s, selection: s.selection.filter((p) => p !== UP) } : s);

/** Pure selection model, Explorer-style. `paths` is the visible, sorted order. */
export function clickSelect(paths: string[], cur: Selection, target: string, mods: { shift: boolean; ctrl: boolean }): Selection {
  if (mods.shift) {
    const anchor = cur.anchor && paths.includes(cur.anchor) ? cur.anchor : target;
    return { selection: range(paths, anchor, target), anchor, cursor: target };
  }
  if (mods.ctrl) {
    const has = cur.selection.includes(target);
    return { selection: has ? cur.selection.filter((p) => p !== target) : [...cur.selection, target], anchor: target, cursor: target };
  }
  return { selection: [target], anchor: target, cursor: target };
}

export function moveSelect(paths: string[], cur: Selection, toIndex: number, extend: boolean): Selection {
  if (paths.length === 0) return cur;
  const idx = Math.max(0, Math.min(paths.length - 1, toIndex));
  const target = paths[idx]!;
  if (extend) {
    const anchor = cur.anchor && paths.includes(cur.anchor) ? cur.anchor : target;
    return { selection: range(paths, anchor, target), anchor, cursor: target };
  }
  return { selection: [target], anchor: target, cursor: target };
}

/**
 * Type to jump, as in Explorer: `typed` is what was typed in quick succession.
 * One letter, or the same letter again, steps through the names starting with it;
 * more letters narrow it down, staying on the current item while it still matches.
 */
export function typeAhead(names: string[], cursor: number, typed: string): number {
  const t = typed.toLowerCase();
  if (!t || names.length === 0) return -1;
  const step = [...t].every((c) => c === t[0]);
  const prefix = step ? t[0]! : t;
  const from = step ? cursor + 1 : Math.max(0, cursor);
  for (let i = 0; i < names.length; i++) {
    const at = (from + i) % names.length;
    if (names[at]!.toLowerCase().startsWith(prefix)) return at;
  }
  return -1;
}

function range(paths: string[], a: string, b: string): string[] {
  const i = paths.indexOf(a);
  const j = paths.indexOf(b);
  const [lo, hi] = i < j ? [i, j] : [j, i];
  return paths.slice(lo, hi + 1);
}
