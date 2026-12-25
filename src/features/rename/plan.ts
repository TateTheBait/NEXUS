import { validateName } from "../../lib/names";
import { isContainer, type Entry } from "../../types/nexus";

export type Letters = "keep" | "lower" | "upper" | "title";

/** What the rename window asks for, applied in this order. */
export interface RenameOptions {
  find: string;
  replace: string;
  matchCase: boolean;
  regex: boolean;
  letters: Letters;
  /** The new name: text with {name}, {n} and {date}. The ending is added to it. */
  pattern: string;
  start: number;
  digits: number;
  /** Find and letters also change the ending (".txt"). */
  ending: boolean;
}

export const DEFAULTS: RenameOptions = { find: "", replace: "", matchCase: false, regex: false, letters: "keep", pattern: "{name}", start: 1, digits: 1, ending: false };

export interface Row {
  path: string;
  from: string;
  to: string;
  changed: boolean;
  problem: string | null;
}

/** "photo.jpg" → ["photo", ".jpg"]. Folders and names like ".env" have no ending. */
export function splitName(e: Pick<Entry, "name" | "kind">): [string, string] {
  const dot = isContainer(e as Entry) ? -1 : e.name.lastIndexOf(".");
  return dot > 0 ? [e.name.slice(0, dot), e.name.slice(dot)] : [e.name, ""];
}

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function letters(s: string, how: Letters): string {
  if (how === "lower") return s.toLowerCase();
  if (how === "upper") return s.toUpperCase();
  // A letter after an apostrophe belongs to the word: "Don't", not "Don'T".
  if (how === "title") return s.toLowerCase().replace(/(^|[^\p{L}\p{N}'’])(\p{L})/gu, (_, before: string, l: string) => before + l.toUpperCase());
  return s;
}

function day(ms: number): string {
  const d = new Date(ms);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}

/**
 * The new name of every entry, and what is wrong with it. `others` are the names in the
 * folder that stay; `sameCase`: names differing only in case are different (servers).
 */
export function planRename(entries: Entry[], o: RenameOptions, others: string[], sameCase: boolean): { rows: Row[]; error: string | null } {
  let find: RegExp | null = null;
  if (o.find) {
    try {
      find = new RegExp(o.regex ? o.find : escape(o.find), `gu${o.matchCase ? "" : "i"}`);
    } catch {
      return { rows: entries.map((e) => ({ path: e.path, from: e.name, to: e.name, changed: false, problem: null })), error: "This regular expression isn't valid." };
    }
  }
  const change = (s: string) => {
    // Only a regular expression may use $1 in the replacement.
    const replaced = find ? (o.regex ? s.replace(find, o.replace) : s.replace(find, () => o.replace)) : s;
    return letters(replaced, o.letters);
  };
  const rows = entries.map((e, i): Row => {
    const [stem, ext] = splitName(e);
    let [name, ending] = [change(stem), ext];
    if (o.ending && ext) {
      const whole = change(e.name);
      const dot = whole.lastIndexOf(".");
      [name, ending] = dot > 0 ? [whole.slice(0, dot), whole.slice(dot)] : [whole, ""];
    }
    const n = String(o.start + i).padStart(o.digits, "0");
    const date = e.modified != null ? day(e.modified) : null;
    const to = (o.pattern.replace(/\{(name|n|date)\}/g, (_, k: string) => (k === "name" ? name : k === "n" ? n : (date ?? ""))) + ending).trim();
    const changed = to !== e.name;
    const problem = !changed ? null : o.pattern.includes("{date}") && !date ? "Its date isn't known." : validateName(to);
    return { path: e.path, from: e.name, to, changed, problem };
  });
  const key = (s: string) => (sameCase ? s : s.toLowerCase());
  const taken = new Set(others.map(key));
  const count = new Map<string, number>();
  for (const r of rows) count.set(key(r.to), (count.get(key(r.to)) ?? 0) + 1);
  for (const r of rows) {
    if (r.problem) continue;
    if (count.get(key(r.to))! > 1) r.problem = "Several items would get this name.";
    else if (r.changed && taken.has(key(r.to))) r.problem = "Another item here has this name.";
  }
  return { rows, error: null };
}
