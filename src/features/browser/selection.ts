import type { Selection } from "../../stores/workspace";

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

function range(paths: string[], a: string, b: string): string[] {
  const i = paths.indexOf(a);
  const j = paths.indexOf(b);
  const [lo, hi] = i < j ? [i, j] : [j, i];
  return paths.slice(lo, hi + 1);
}
