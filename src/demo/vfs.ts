// Browser demo only: a small in-memory file system. Nothing here reads or
// writes a real disk or server; everything is gone when the page is reloaded.
import type { Entry, ErrorKind, NexusError } from "../types/nexus";

export interface DemoNode {
  name: string;
  dir: boolean;
  parent: DemoNode | null;
  /** Keyed by lower-cased name on Windows storage, by exact name elsewhere. */
  children: Map<string, DemoNode>;
  size: number;
  modified: number;
  created: number;
  hidden: boolean;
  readonly: boolean;
  mode: number;
  /** Real contents, for text files. `doc`: the text stands for a Word file or similar. */
  text?: string;
  doc?: boolean;
  sheets?: Record<string, string[][]>;
  /** Seed for a drawn sample picture. */
  art?: number;
  tone?: number;
  /** Files with the same tag count as having identical contents. */
  tag: string;
  archive?: DemoArchive;
  /** Inside an archive: needs its password. */
  locked?: boolean;
}

export interface DemoArchive {
  root: DemoNode;
  format: string;
  password?: string;
}

export function fail(kind: ErrorKind, message: string, hint?: string): NexusError {
  return { kind, message, ...(hint ? { hint } : {}) };
}

let tags = 0;
export function makeNode(name: string, dir: boolean, extra: Partial<DemoNode> = {}): DemoNode {
  const now = Date.now();
  return { name, dir, parent: null, children: new Map(), size: 0, modified: now, created: now, hidden: false, readonly: false, mode: dir ? 0o755 : 0o644, tag: `t${++tags}`, ...extra };
}

export const bytesOf = (text: string) => new TextEncoder().encode(text).length;
export const extOf = (name: string) => {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
};

/** One storage location: this PC (several drives), a share, a server or an opened archive. */
export class Space {
  constructor(
    readonly providerId: string,
    /** Root path ("C:\\", "\\\\nas\\media\\", "/") to its folder. */
    readonly roots: Map<string, DemoNode>,
    readonly windows: boolean,
    readonly readOnly = false,
  ) {}

  key(name: string) {
    return this.windows ? name.toLowerCase() : name;
  }

  private split(path: string): { root: string; rest: string[] } {
    const p = this.windows ? path.replace(/\//g, "\\") : path;
    const probe = (this.windows ? `${p.replace(/\\+$/, "")}\\` : p).toLowerCase();
    for (const root of this.roots.keys()) {
      if (!probe.startsWith(root.toLowerCase())) continue;
      const rest = p.slice(root.length).split(this.windows ? "\\" : "/").filter(Boolean);
      if (rest.some((s) => s === "." || s === "..")) throw fail("path_traversal", "Paths with \"..\" aren't accepted.");
      return { root, rest };
    }
    if (this.windows && p.startsWith("\\\\")) throw fail("unavailable", `"${path}" can't be reached.`, "The browser demo has no network access. Try the sample NAS under Remote & Cloud.");
    throw fail("not_found", `"${path}" doesn't exist.`, "The browser demo only has its own sample drives.");
  }

  find(path: string): DemoNode | null {
    const { root, rest } = this.split(path);
    let n: DemoNode | undefined = this.roots.get(root);
    for (const part of rest) n = n?.children.get(this.key(part));
    return n ?? null;
  }

  get(path: string): DemoNode {
    const n = this.find(path);
    if (!n) throw fail("not_found", `"${path}" no longer exists.`);
    return n;
  }

  getDir(path: string): DemoNode {
    const n = this.get(path);
    if (!n.dir) throw fail("invalid_path", `"${path}" is a file, not a folder.`);
    return n;
  }

  join(dir: string, name: string) {
    const sep = this.windows ? "\\" : "/";
    return dir.endsWith(sep) ? dir + name : dir + sep + name;
  }

  pathOf(n: DemoNode): string {
    if (n.parent) return this.join(this.pathOf(n.parent), n.name);
    for (const [root, node] of this.roots) if (node === n) return root;
    return n.name;
  }

  child(dir: DemoNode, name: string) {
    return dir.children.get(this.key(name));
  }

  attach(dir: DemoNode, n: DemoNode) {
    n.parent = dir;
    dir.children.set(this.key(n.name), n);
  }

  detach(n: DemoNode) {
    const p = n.parent;
    if (p) for (const [k, v] of p.children) if (v === n) p.children.delete(k);
    n.parent = null;
  }

  /** `name (2).ext`, as the desktop app names the second copy. */
  unique(dir: DemoNode, name: string): string {
    const dot = name.lastIndexOf(".");
    const [stem, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
    let i = 2;
    while (this.child(dir, `${stem} (${i})${ext}`)) i++;
    return `${stem} (${i})${ext}`;
  }

  /** Copy a node (and everything in it) for this location's naming rules. */
  clone(n: DemoNode): DemoNode {
    const c: DemoNode = { ...n, parent: null, children: new Map() };
    for (const k of n.children.values()) this.attach(c, this.clone(k));
    return c;
  }

  entry(n: DemoNode): Entry {
    return {
      name: n.parent ? n.name : this.pathOf(n),
      path: this.pathOf(n),
      kind: n.dir ? "directory" : "file",
      size: n.dir ? null : n.size,
      modified: n.modified,
      created: this.windows ? n.created : null,
      extension: n.dir ? null : extOf(n.name) || null,
      hidden: n.hidden || (!this.windows && n.name.startsWith(".")),
      system: false,
      readonly: n.readonly,
    };
  }
}

export function* walk(n: DemoNode): Generator<DemoNode> {
  yield n;
  for (const c of n.children.values()) yield* walk(c);
}

export function totals(n: DemoNode) {
  let files = 0;
  let bytes = 0;
  for (const x of walk(n)) if (!x.dir) (files++, (bytes += x.size));
  return { files, bytes };
}

export const isWithin = (n: DemoNode | null, ancestor: DemoNode): boolean => !!n && (n === ancestor || isWithin(n.parent, ancestor));
